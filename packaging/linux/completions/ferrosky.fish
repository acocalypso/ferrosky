# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_ferrosky_global_optspecs
    string join \n h/help V/version
end

function __fish_ferrosky_needs_command
    # Figure out if the current invocation already has a command.
    set -l cmd (commandline -opc)
    set -e cmd[1]
    argparse -s (__fish_ferrosky_global_optspecs) -- $cmd 2>/dev/null
    or return
    if set -q argv[1]
        # Also print the command, so this can be used to figure out what it is.
        echo $argv[1]
        return 1
    end
    return 0
end

function __fish_ferrosky_using_subcommand
    set -l cmd (__fish_ferrosky_needs_command)
    test -z "$cmd"
    and return 1
    contains -- $cmd[1] $argv
end

complete -c ferrosky -n "__fish_ferrosky_needs_command" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_needs_command" -s V -l version -d 'Print version'
complete -c ferrosky -n "__fish_ferrosky_needs_command" -f -a "setup" -d 'Set up this computer: start the daemon, and choose whether browsers and AI programs may connect. Run it again at any time to change the answers'
complete -c ferrosky -n "__fish_ferrosky_needs_command" -f -a "update" -d 'Look for a new version of Ferrosky on this computer and install it'
complete -c ferrosky -n "__fish_ferrosky_needs_command" -f -a "service" -d 'Configure daemon startup'
complete -c ferrosky -n "__fish_ferrosky_needs_command" -f -a "diagnostics" -d 'Download a diagnostics bundle (logs, state, configuration) from a running daemon'
complete -c ferrosky -n "__fish_ferrosky_needs_command" -f -a "api" -d 'List, explain and run any operation of the daemon\'s API'
complete -c ferrosky -n "__fish_ferrosky_needs_command" -f -a "events" -d 'Print live events, one JSON object per line'
complete -c ferrosky -n "__fish_ferrosky_needs_command" -f -a "mcp" -d 'Serve MCP over standard input and output for an agent client, or print its configuration'
complete -c ferrosky -n "__fish_ferrosky_needs_command" -f -a "token" -d 'Manage the access tokens of apps and scripts'
complete -c ferrosky -n "__fish_ferrosky_needs_command" -f -a "password" -d 'Set or replace the access password that every further device signs in with'
complete -c ferrosky -n "__fish_ferrosky_needs_command" -f -a "plugin" -d 'Manage plugins: list, catalogue, install, update, rollback, remove, enable, disable, start, stop and logs'
complete -c ferrosky -n "__fish_ferrosky_needs_command" -f -a "sdk" -d 'Obtain a verified vendor SDK archive'
complete -c ferrosky -n "__fish_ferrosky_needs_command" -f -a "solvers" -d 'Plate-solver status and solver data on a running daemon. Nothing is downloaded unless you run `install`'
complete -c ferrosky -n "__fish_ferrosky_needs_command" -f -a "completions" -d 'Print the completions of this command for a shell'
complete -c ferrosky -n "__fish_ferrosky_needs_command" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand setup" -l web -d 'Operate Ferrosky from a browser on this computer and in the network' -r -f -a "on\t''
off\t''"
complete -c ferrosky -n "__fish_ferrosky_using_subcommand setup" -l mcp -d 'Let AI programs connect (MCP)' -r -f -a "on\t''
off\t''"
complete -c ferrosky -n "__fish_ferrosky_using_subcommand setup" -l indi -d 'Install the INDI server and these driver packages, separated by commas, for example `indi-eqmod,indi-gphoto`. `server` installs the server with its own drivers only (Linux)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand setup" -l hotspot -d 'Open a Wi-Fi network of its own after a start without a known network, always or never (Linux)' -r -f -a "auto\t'After a start without a known network'
always\t'After every start'
off\t'Never'"
complete -c ferrosky -n "__fish_ferrosky_using_subcommand setup" -l usb -d 'Attach USB drives and save pictures on them while they are there (Linux without a desktop)' -r -f -a "on\t''
off\t''"
complete -c ferrosky -n "__fish_ferrosky_using_subcommand setup" -l instance -d 'Running local instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand setup" -l url -d 'Daemon root URL, overriding the local instance' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand setup" -l token -d 'API token with the admin scope' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand setup" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand setup" -l start -d 'Start the daemon now and with the computer, without asking (Linux)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand setup" -l firewall -d 'Open the port in the firewall of this computer, without asking (ufw or firewalld)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand setup" -l password-stdin -d 'Read the access password as one line from standard input, if none is set yet'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand setup" -l status -d 'Only show the current state'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand setup" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand update; and not __fish_seen_subcommand_from service help" -l channel -d 'Which releases count: finished ones (stable) or pre-releases too (beta). Before 1.0 it is beta' -r -f -a "stable\t''
beta\t''"
complete -c ferrosky -n "__fish_ferrosky_using_subcommand update; and not __fish_seen_subcommand_from service help" -l check -d 'Only say whether there is a new version'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand update; and not __fish_seen_subcommand_from service help" -s y -l yes -d 'Install without asking'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand update; and not __fish_seen_subcommand_from service help" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand update; and not __fish_seen_subcommand_from service help" -f -a "service" -d 'Work on the request of the daemon. Started by systemd'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand update; and not __fish_seen_subcommand_from service help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand update; and __fish_seen_subcommand_from service" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand update; and __fish_seen_subcommand_from help" -f -a "service" -d 'Work on the request of the daemon. Started by systemd'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand update; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand service; and not __fish_seen_subcommand_from install uninstall help" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand service; and not __fish_seen_subcommand_from install uninstall help" -f -a "install" -d 'Configure startup for a named daemon instance'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand service; and not __fish_seen_subcommand_from install uninstall help" -f -a "uninstall" -d 'Stop a named daemon and remove its autostart registration'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand service; and not __fish_seen_subcommand_from install uninstall help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand service; and __fish_seen_subcommand_from install" -l instance -d 'Instance name (lowercase letters, digits and hyphens, up to 32 characters)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand service; and __fish_seen_subcommand_from install" -l user -d 'Use the current user\'s login session instead of a machine-wide service'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand service; and __fish_seen_subcommand_from install" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand service; and __fish_seen_subcommand_from uninstall" -l instance -d 'Instance name (lowercase letters, digits and hyphens, up to 32 characters)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand service; and __fish_seen_subcommand_from uninstall" -l user -d 'Use the current user\'s login session instead of a machine-wide service'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand service; and __fish_seen_subcommand_from uninstall" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand service; and __fish_seen_subcommand_from help" -f -a "install" -d 'Configure startup for a named daemon instance'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand service; and __fish_seen_subcommand_from help" -f -a "uninstall" -d 'Stop a named daemon and remove its autostart registration'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand service; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand diagnostics" -s o -l out -d 'Output file or directory (default: the daemon\'s file name in the current directory)' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand diagnostics" -l days -d 'Days of logs to include (1-14)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand diagnostics" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand diagnostics" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand diagnostics" -l token -d 'API token with the admin scope (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand diagnostics" -l include-incidents -d 'Include the archives of the three newest guiding incidents'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand diagnostics" -l include-location -d 'Keep the site latitude and longitude unmasked'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand diagnostics" -l no-guide-logs -d 'Leave out the guide logs'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand diagnostics" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and not __fish_seen_subcommand_from list show call help" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and not __fish_seen_subcommand_from list show call help" -f -a "list" -d 'List the operations of the daemon, with the scope each one needs'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and not __fish_seen_subcommand_from list show call help" -f -a "show" -d 'Show the parameters and the request body of an operation'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and not __fish_seen_subcommand_from list show call help" -f -a "call" -d 'Run an operation and print its answer'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and not __fish_seen_subcommand_from list show call help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from list" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from list" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from list" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from list" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from list" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from show" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from show" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from show" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from show" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from show" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from call" -l data -d 'Request body: JSON text, `@file`, or `-` for standard input' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from call" -s o -l out -d 'Write the answer to this file. Needed for images and archives on a terminal' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from call" -l timeout -d 'Stop following a job after this many seconds; the job itself goes on' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from call" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from call" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from call" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from call" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from call" -l no-wait -d 'Return the started job at once instead of following it to its end'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from call" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from help" -f -a "list" -d 'List the operations of the daemon, with the scope each one needs'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from help" -f -a "show" -d 'Show the parameters and the request body of an operation'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from help" -f -a "call" -d 'Run an operation and print its answer'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand api; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand events" -l after -d 'First replay the events after this sequence number' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand events" -l count -d 'Stop after this many events' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand events" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand events" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand events" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand events" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand events" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and not __fish_seen_subcommand_from config help" -l toolsets -d 'Toolsets to offer, comma-separated: `core` (always), `operations`, `sequencer`. Without it the setting of the daemon counts' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and not __fish_seen_subcommand_from config help" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and not __fish_seen_subcommand_from config help" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and not __fish_seen_subcommand_from config help" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and not __fish_seen_subcommand_from config help" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and not __fish_seen_subcommand_from config help" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and not __fish_seen_subcommand_from config help" -f -a "config" -d 'Print the configuration an MCP client needs to start this server'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and not __fish_seen_subcommand_from config help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and __fish_seen_subcommand_from config" -l client -d 'The client the snippet is for' -r -f -a "generic\t'A plain `command`, `args` and `env` object'
claude\t'`claude_desktop_config.json` of Claude Desktop'
claude-code\t'The command that adds the server to Claude Code'
vscode\t'`.vscode/mcp.json` of VS Code'"
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and __fish_seen_subcommand_from config" -l toolsets -d 'Toolsets to offer, comma-separated. Without it the setting of the daemon counts' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and __fish_seen_subcommand_from config" -l new-token -d 'Create a token with these rights for the client and put it into the configuration' -r -f -a "read\t'Read state, events, previews and files'
control\t'Also operate devices, captures, jobs and sequences'
admin\t'Also change settings, profiles and tokens'"
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and __fish_seen_subcommand_from config" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and __fish_seen_subcommand_from config" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and __fish_seen_subcommand_from config" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and __fish_seen_subcommand_from config" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and __fish_seen_subcommand_from config" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and __fish_seen_subcommand_from help" -f -a "config" -d 'Print the configuration an MCP client needs to start this server'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand mcp; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and not __fish_seen_subcommand_from create list revoke help" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and not __fish_seen_subcommand_from create list revoke help" -f -a "create" -d 'Create a token and print it once (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and not __fish_seen_subcommand_from create list revoke help" -f -a "list" -d 'List all tokens without their secrets (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and not __fish_seen_subcommand_from create list revoke help" -f -a "revoke" -d 'Revoke a token, including the one of a signed-in phone or computer (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and not __fish_seen_subcommand_from create list revoke help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from create" -l scope -d 'What the token may do' -r -f -a "read\t'Read state, events, previews and files'
control\t'Also operate devices, captures, jobs and sequences'
admin\t'Also change settings, profiles and tokens'"
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from create" -l expires-days -d 'Days until the token expires (1 to 3650). Unlimited when left out' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from create" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from create" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from create" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from create" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from create" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from list" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from list" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from list" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from list" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from list" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from revoke" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from revoke" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from revoke" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from revoke" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from revoke" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from help" -f -a "create" -d 'Create a token and print it once (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from help" -f -a "list" -d 'List all tokens without their secrets (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from help" -f -a "revoke" -d 'Revoke a token, including the one of a signed-in phone or computer (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand token; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand password" -l instance -d 'Running local instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand password" -l url -d 'Daemon root URL, overriding the local instance' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand password" -l token -d 'API token with the admin scope' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand password" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand password" -l stdin -d 'Read the password as one line from standard input, for scripts'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand password" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "list" -d 'List the installed plugins'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "info" -d 'Show one installed plugin: state, version, trust, permissions and extensions'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "catalog" -d 'Show the cached plugin catalogue'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "install" -d 'Install a plugin from the catalogue or from a signed archive (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "update" -d 'Update a plugin from the catalogue or from a signed archive; the previous version is kept for `rollback` (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "rollback" -d 'Switch back to the kept previous version (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "remove" -d 'Remove a plugin; its data and logs stay (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "enable" -d 'Enable a plugin (it starts with the daemon) and start it (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "disable" -d 'Disable a plugin and stop it (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "start" -d 'Start a plugin without enabling it'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "stop" -d 'Stop a plugin without disabling it'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "logs" -d 'Print the last lines of a plugin\'s log'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "new" -d 'For authors: create a new plugin project in Rust'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "pack" -d 'For authors: put the built program, `plugin.toml` and the licence into a package'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "keygen" -d 'For authors: make the key pair that signs the packages'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "sign" -d 'For authors: sign packages. The password of the key comes from `FERROSKY_PLUGIN_KEY_PASSWORD`'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "verify" -d 'Check the signature and the content of packages'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "catalog-entry" -d 'For authors: write the catalogue entry of a release'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "catalog-check" -d 'For catalogues: check the entries, and the packages that are new since `--base`'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "catalog-index" -d 'For catalogues: build and sign the index that Ferrosky downloads'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and not __fish_seen_subcommand_from list info catalog install update rollback remove enable disable start stop logs new pack keygen sign verify catalog-entry catalog-check catalog-index help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from list" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from list" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from list" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from list" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from list" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from info" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from info" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from info" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from info" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from info" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from install" -l id -d 'Catalogue id' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from install" -l version -d 'Catalogue version (default: the newest compatible release)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from install" -l archive -d 'Archive to upload (`.tar.gz` or `.zip`)' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from install" -l signature -d 'The archive\'s minisign signature (default: `<archive>.minisig`)' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from install" -l public-key -d 'The author\'s minisign public key, the line or the file with it (for a plugin that is not in the catalogue)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from install" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from install" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from install" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from install" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from install" -l no-enable -d 'Do not enable and start the plugin after installing'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from install" -l accept-permissions -d 'Grant every requested permission at once. Without it, the daemon asks with a prompt that a client (GUI or `POST /prompts/{id}/answer`) must answer'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from install" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from update" -l version -d 'Catalogue version (default: the newest compatible release)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from update" -l archive -d 'Archive to upload instead of a catalogue release' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from update" -l signature -d 'The archive\'s minisign signature (default: `<archive>.minisig`)' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from update" -l public-key -d 'The author\'s minisign public key, the line or the file with it (for a plugin that is not in the catalogue)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from update" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from update" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from update" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from update" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from update" -l accept-permissions -d 'Grant every requested permission at once. Without it, the daemon asks with a prompt that a client (GUI or `POST /prompts/{id}/answer`) must answer'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from update" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from rollback" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from rollback" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from rollback" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from rollback" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from rollback" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from remove" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from remove" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from remove" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from remove" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from remove" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from enable" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from enable" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from enable" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from enable" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from enable" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from disable" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from disable" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from disable" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from disable" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from disable" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from start" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from start" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from start" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from start" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from start" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from stop" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from stop" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from stop" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from stop" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from stop" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from logs" -l tail -d 'Number of lines' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from logs" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from logs" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from logs" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from logs" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from logs" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from new" -l name -d 'Name for users (default: from the id)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from new" -l dir -d 'Folder to create (default: the id)' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from new" -l template -d 'Folder with a template, for example a clone of `ferrosky-plugin-template`, to work without the internet (default: download it from GitHub)' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from new" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from pack" -l dir -d 'Folder with `plugin.toml` and `LICENSE`' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from pack" -l target -d 'System the program is built for (default: this one)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from pack" -l binary -d 'The program (default: from Cargo\'s release folder)' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from pack" -l include -d 'Another file or folder of the plugin folder to put into the package. Repeatable' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from pack" -l out -d 'Folder for the package (default: `dist` in the plugin folder)' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from pack" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from keygen" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from sign" -l key -d 'File with the private key (default: its content in `FERROSKY_PLUGIN_KEY`)' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from sign" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from verify" -l public-key -d 'The author\'s public key: the line, or the file with it' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from verify" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog-entry" -l public-key -d 'The author\'s public key: the line, or the file with it' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog-entry" -l url -d 'Address of the release files (default: the GitHub release `v<version>` of the repository)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog-entry" -l file -d 'The entry to update, `plugins/<id>.toml` of the catalogue. It is created if missing. Without it, the entry is printed' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog-entry" -l description -d 'One line about the plugin (for a new entry)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog-entry" -l category -d 'Category, for example `capture`. Repeatable (for a new entry)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog-entry" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog-check" -l base -d 'Checkout before the change. Only new releases are downloaded then, and a known plugin has to keep its repository, its key and its published releases' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog-check" -l offline -d 'Check the files only and download nothing'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog-check" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog-index" -l out -d 'The index to write; its signature goes to `<FILE>.minisig`' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog-index" -l key -d 'File with the private key of the catalogue (default: its content in `FERROSKY_PLUGIN_KEY`)' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from catalog-index" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "list" -d 'List the installed plugins'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "info" -d 'Show one installed plugin: state, version, trust, permissions and extensions'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "catalog" -d 'Show the cached plugin catalogue'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "install" -d 'Install a plugin from the catalogue or from a signed archive (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "update" -d 'Update a plugin from the catalogue or from a signed archive; the previous version is kept for `rollback` (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "rollback" -d 'Switch back to the kept previous version (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "remove" -d 'Remove a plugin; its data and logs stay (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "enable" -d 'Enable a plugin (it starts with the daemon) and start it (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "disable" -d 'Disable a plugin and stop it (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "start" -d 'Start a plugin without enabling it'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "stop" -d 'Stop a plugin without disabling it'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "logs" -d 'Print the last lines of a plugin\'s log'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "new" -d 'For authors: create a new plugin project in Rust'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "pack" -d 'For authors: put the built program, `plugin.toml` and the licence into a package'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "keygen" -d 'For authors: make the key pair that signs the packages'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "sign" -d 'For authors: sign packages. The password of the key comes from `FERROSKY_PLUGIN_KEY_PASSWORD`'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "verify" -d 'Check the signature and the content of packages'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "catalog-entry" -d 'For authors: write the catalogue entry of a release'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "catalog-check" -d 'For catalogues: check the entries, and the packages that are new since `--base`'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "catalog-index" -d 'For catalogues: build and sign the index that Ferrosky downloads'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand sdk; and not __fish_seen_subcommand_from fetch help" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand sdk; and not __fish_seen_subcommand_from fetch help" -f -a "fetch" -d 'Download a published HTTPS archive and verify its SHA-256 digest'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand sdk; and not __fish_seen_subcommand_from fetch help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand sdk; and __fish_seen_subcommand_from fetch" -l url -d 'HTTPS release archive published by the SDK vendor' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand sdk; and __fish_seen_subcommand_from fetch" -l sha256 -d 'Expected SHA-256 digest from a trusted release record' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand sdk; and __fish_seen_subcommand_from fetch" -l output -d 'New archive file to create after verification' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand sdk; and __fish_seen_subcommand_from fetch" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand sdk; and __fish_seen_subcommand_from help" -f -a "fetch" -d 'Download a published HTTPS archive and verify its SHA-256 digest'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand sdk; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and not __fish_seen_subcommand_from status install remove help" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and not __fish_seen_subcommand_from status install remove help" -f -a "status" -d 'Show which plate solvers can run and the state of the Skyshot index'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and not __fish_seen_subcommand_from status install remove help" -f -a "install" -d 'Download and install solver data on the daemon host (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and not __fish_seen_subcommand_from status install remove help" -f -a "remove" -d 'Remove installed solver data from the daemon host (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and not __fish_seen_subcommand_from status install remove help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from status" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from status" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from status" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from status" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from status" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from install" -l package -d 'Index package' -r -f -a "full\t'Learned full-sky index, 838 MB download (fields of about 0.24 to 12.5 degrees)'
wide\t'Small wide-field index, 17 MB download (about 5.3 to 12.5 degrees)'
deep\t'Narrow-field companion of full, 4.1 GB download (about 0.17 to 0.5 degrees)'"
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from install" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from install" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from install" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from install" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from install" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from remove" -l package -d 'Index package' -r -f -a "full\t'Learned full-sky index, 838 MB download (fields of about 0.24 to 12.5 degrees)'
wide\t'Small wide-field index, 17 MB download (about 5.3 to 12.5 degrees)'
deep\t'Narrow-field companion of full, 4.1 GB download (about 0.17 to 0.5 degrees)'"
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from remove" -l instance -d 'Daemon instance whose registered port is used' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from remove" -l url -d 'Daemon URL (overrides --instance), e.g. `http://astropi:7420`' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from remove" -l token -d 'API token (not needed on the daemon\'s own host)' -r
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from remove" -l ca -d 'Additional PEM-encoded CA certificates for HTTPS' -r -F
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from remove" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from help" -f -a "status" -d 'Show which plate solvers can run and the state of the Skyshot index'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from help" -f -a "install" -d 'Download and install solver data on the daemon host (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from help" -f -a "remove" -d 'Remove installed solver data from the daemon host (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand solvers; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand completions" -s h -l help -d 'Print help'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and not __fish_seen_subcommand_from setup update service diagnostics api events mcp token password plugin sdk solvers completions help" -f -a "setup" -d 'Set up this computer: start the daemon, and choose whether browsers and AI programs may connect. Run it again at any time to change the answers'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and not __fish_seen_subcommand_from setup update service diagnostics api events mcp token password plugin sdk solvers completions help" -f -a "update" -d 'Look for a new version of Ferrosky on this computer and install it'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and not __fish_seen_subcommand_from setup update service diagnostics api events mcp token password plugin sdk solvers completions help" -f -a "service" -d 'Configure daemon startup'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and not __fish_seen_subcommand_from setup update service diagnostics api events mcp token password plugin sdk solvers completions help" -f -a "diagnostics" -d 'Download a diagnostics bundle (logs, state, configuration) from a running daemon'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and not __fish_seen_subcommand_from setup update service diagnostics api events mcp token password plugin sdk solvers completions help" -f -a "api" -d 'List, explain and run any operation of the daemon\'s API'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and not __fish_seen_subcommand_from setup update service diagnostics api events mcp token password plugin sdk solvers completions help" -f -a "events" -d 'Print live events, one JSON object per line'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and not __fish_seen_subcommand_from setup update service diagnostics api events mcp token password plugin sdk solvers completions help" -f -a "mcp" -d 'Serve MCP over standard input and output for an agent client, or print its configuration'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and not __fish_seen_subcommand_from setup update service diagnostics api events mcp token password plugin sdk solvers completions help" -f -a "token" -d 'Manage the access tokens of apps and scripts'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and not __fish_seen_subcommand_from setup update service diagnostics api events mcp token password plugin sdk solvers completions help" -f -a "password" -d 'Set or replace the access password that every further device signs in with'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and not __fish_seen_subcommand_from setup update service diagnostics api events mcp token password plugin sdk solvers completions help" -f -a "plugin" -d 'Manage plugins: list, catalogue, install, update, rollback, remove, enable, disable, start, stop and logs'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and not __fish_seen_subcommand_from setup update service diagnostics api events mcp token password plugin sdk solvers completions help" -f -a "sdk" -d 'Obtain a verified vendor SDK archive'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and not __fish_seen_subcommand_from setup update service diagnostics api events mcp token password plugin sdk solvers completions help" -f -a "solvers" -d 'Plate-solver status and solver data on a running daemon. Nothing is downloaded unless you run `install`'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and not __fish_seen_subcommand_from setup update service diagnostics api events mcp token password plugin sdk solvers completions help" -f -a "completions" -d 'Print the completions of this command for a shell'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and not __fish_seen_subcommand_from setup update service diagnostics api events mcp token password plugin sdk solvers completions help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from update" -f -a "service" -d 'Work on the request of the daemon. Started by systemd'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from service" -f -a "install" -d 'Configure startup for a named daemon instance'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from service" -f -a "uninstall" -d 'Stop a named daemon and remove its autostart registration'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from api" -f -a "list" -d 'List the operations of the daemon, with the scope each one needs'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from api" -f -a "show" -d 'Show the parameters and the request body of an operation'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from api" -f -a "call" -d 'Run an operation and print its answer'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from mcp" -f -a "config" -d 'Print the configuration an MCP client needs to start this server'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from token" -f -a "create" -d 'Create a token and print it once (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from token" -f -a "list" -d 'List all tokens without their secrets (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from token" -f -a "revoke" -d 'Revoke a token, including the one of a signed-in phone or computer (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "list" -d 'List the installed plugins'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "info" -d 'Show one installed plugin: state, version, trust, permissions and extensions'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "catalog" -d 'Show the cached plugin catalogue'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "install" -d 'Install a plugin from the catalogue or from a signed archive (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "update" -d 'Update a plugin from the catalogue or from a signed archive; the previous version is kept for `rollback` (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "rollback" -d 'Switch back to the kept previous version (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "remove" -d 'Remove a plugin; its data and logs stay (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "enable" -d 'Enable a plugin (it starts with the daemon) and start it (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "disable" -d 'Disable a plugin and stop it (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "start" -d 'Start a plugin without enabling it'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "stop" -d 'Stop a plugin without disabling it'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "logs" -d 'Print the last lines of a plugin\'s log'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "new" -d 'For authors: create a new plugin project in Rust'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "pack" -d 'For authors: put the built program, `plugin.toml` and the licence into a package'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "keygen" -d 'For authors: make the key pair that signs the packages'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "sign" -d 'For authors: sign packages. The password of the key comes from `FERROSKY_PLUGIN_KEY_PASSWORD`'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "verify" -d 'Check the signature and the content of packages'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "catalog-entry" -d 'For authors: write the catalogue entry of a release'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "catalog-check" -d 'For catalogues: check the entries, and the packages that are new since `--base`'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "catalog-index" -d 'For catalogues: build and sign the index that Ferrosky downloads'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from sdk" -f -a "fetch" -d 'Download a published HTTPS archive and verify its SHA-256 digest'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from solvers" -f -a "status" -d 'Show which plate solvers can run and the state of the Skyshot index'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from solvers" -f -a "install" -d 'Download and install solver data on the daemon host (admin token)'
complete -c ferrosky -n "__fish_ferrosky_using_subcommand help; and __fish_seen_subcommand_from solvers" -f -a "remove" -d 'Remove installed solver data from the daemon host (admin token)'
