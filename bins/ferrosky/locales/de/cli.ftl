# Texte der Kommandozeile `ferrosky` für Menschen. Hilfetexte, JSON und `ferrosky mcp` bleiben Englisch.
# So wird übersetzt: docs/TRANSLATING.md.

cli-answer-yes-or-no = Bitte j oder n eingeben.
cli-question-unanswered = Die Frage wurde nicht beantwortet. Es wurde nichts weiter geändert.

## Daemon connection, errors and jobs
cli-not-running = Kein Dienst auf diesem Computer antwortet.
cli-unreachable = Ferrosky läuft nicht oder ist unter dieser Adresse nicht erreichbar. ({ $detail })
cli-invalid-url = Ungültige Adresse: { $url }
cli-url-not-allowed = Erwartet wird eine HTTP(S)-Adresse ohne Zugangsdaten, Abfrage oder Fragment.
cli-no-port = Für die Instanz '{ $instance }' ist kein Port eingetragen.
cli-asking = Anfrage an { $url }
cli-reading-ca = CA-Zertifikate aus { $path } lesen
cli-job-still-running = Der Auftrag { $job } läuft noch.
cli-job-cancelling = Wird abgebrochen ...
cli-job-cancelled = Der Auftrag { $job } wurde abgebrochen.
cli-job-failed = Der Auftrag { $job } ist fehlgeschlagen: { $reason }
cli-job-unknown-error = unbekannter Fehler
cli-state-queued = wartet
cli-state-running = läuft
cli-state-succeeded = fertig
cli-state-failed = fehlgeschlagen
cli-state-cancelled = abgebrochen

## ferrosky setup
cli-setup-start-first = Ferrosky läuft nicht. Starte die Ferrosky-App oder den Dienst und versuche es erneut.
cli-setup-start-question = Ferrosky läuft noch nicht. Jetzt starten, und künftig mit dem Computer?
cli-setup-not-running-unchanged = Ohne laufendes Ferrosky lässt sich nichts einstellen. Nichts wurde geändert.
cli-setup-cannot-start = Starten nicht möglich. Es braucht Administratorrechte: sudo ferrosky setup. Startet es auch damit nicht, steht der Grund im Protokoll: journalctl -u 'ferroskyd@*'
cli-setup-service-silent = Der Dienst antwortet nicht. Siehe: journalctl -u ferroskyd@{ $instance }
cli-setup-no-terminal = Ohne Terminal kann nicht gefragt werden. Nutze --web on|off, --mcp on|off, --password-stdin, --indi PAKETE, --hotspot auto|always|off, --usb on|off, --start oder --status.
cli-setup-web-not-installed = Zu diesem Dienst ist kein Webinterface installiert.
cli-setup-on = an
cli-setup-off = aus
cli-setup-web = Webinterface
cli-setup-not-installed = nicht installiert
cli-setup-mcp = KI-Programme (MCP)
cli-setup-phone = So meldest du ein Handy, Tablet oder einen anderen Computer an:
cli-setup-scan = Im selben Netzwerk den QR-Code scannen oder diese Adresse öffnen:
cli-setup-sign-in = Mit dem Passwort anmelden.
cli-setup-password = Zugriffspasswort
cli-setup-password-set = festgelegt
cli-setup-password-missing = nicht festgelegt
cli-setup-password-purpose = Lege ein Passwort fest. Damit meldet sich jedes weitere Gerät an, zum Beispiel dein Handy.
cli-setup-password-change = Das Passwort ist schon festgelegt. Ändern kannst du es mit: ferrosky password
cli-setup-first-device = Es ist noch kein Passwort festgelegt: Das erste Gerät in deinem Netzwerk, das die Adresse öffnet, legt es fest. Besser jetzt selbst: ferrosky password
cli-setup-nobody = Es ist noch kein Passwort festgelegt, daher kann sich kein Gerät anmelden. Lege es fest mit: ferrosky password
cli-setup-firewall-question = Auf diesem Computer ist eine Firewall aktiv. Port { $port } öffnen, damit andere Geräte Ferrosky erreichen?
cli-setup-firewall-unchanged = Die Firewall ist unverändert. Bei Bedarf selbst öffnen mit:
cli-setup-web-question = Ferrosky im Browser bedienen, auch vom Handy in deinem Netzwerk?
cli-setup-mcp-question = Dürfen KI-Programme wie Claude sich verbinden (MCP)? Sie können Ferrosky dann auf Zuruf abfragen und, mit einem Zugangsschlüssel von dir, auch steuern.
cli-setup-mcp-next = Ein KI-Programm einrichten: ferrosky mcp config --client claude
cli-setup-change-later = Diese Antworten lassen sich jederzeit ändern: in den Einstellungen oder mit ferrosky setup
cli-setup-installed = installiert
cli-setup-indi = INDI-Server
cli-setup-indi-question = Nutzt du eine Montierung, einen Fokussierer oder ein anderes Gerät über INDI? Dann wird jetzt der INDI-Server installiert. Kameras von ZWO und Player One kommen auch ohne ihn aus.
cli-setup-indi-more = Weitere INDI-Treiber installieren?
cli-setup-indi-list = Der Server bringt Treiber für viele Geräte mit, darunter OnStep, Celestron, iOptron, LX200 und Moonlite. Diese Pakete enthalten weitere:
cli-setup-indi-which = Nummern oder Namen der Treiber, die du brauchst, mit Leerzeichen getrennt (Eingabetaste für keinen):
cli-setup-indi-unknown = Ein Treiberpaket "{ $name }" lässt sich nicht installieren.
cli-setup-indi-failed = INDI wurde nicht installiert, der Grund steht oben. Alles andere ist eingestellt. Noch einmal versuchen: { $command }
cli-setup-indi-next = INDI ist bereit. Wähle jetzt deine Treiber in Ferrosky: Öffne die Seite mit deinen Geräten und dort "Gerät wird nicht gefunden?".
cli-setup-indi-aur = Unter Arch Linux liegen weitere Treiber im AUR und heißen libindi-<Name>, zum Beispiel für HEQ5- und EQ6-Montierungen: paru -S libindi-eqmod
cli-setup-indi-by-hand = Ferrosky kann INDI nur auf diesem Computer und nur mit apt oder pacman installieren. Installiere es dort mit der Paketverwaltung.
cli-setup-hotspot-question = Dieser Computer kann ein eigenes WLAN öffnen, wenn er nach dem Start kein bekanntes Netzwerk findet, zum Beispiel draußen auf dem Feld. Dein Handy, Tablet oder Laptop verbindet sich dann direkt mit ihm. Einrichten?
cli-setup-hotspot-impossible = Hier lässt sich kein Hotspot einrichten. Dafür braucht es ein Linux-Paket von Ferrosky, NetworkManager und WLAN.
cli-setup-hotspot-failed = Der Hotspot wurde nicht eingerichtet, der Grund steht oben. Alles andere ist eingestellt. Noch einmal versuchen: sudo ferrosky-hotspot on
cli-setup-usb-question = Auf diesem Computer läuft kein Desktop, der USB-Sticks einhängt. Ferrosky kann das übernehmen und die Bilder auf dem Stick oder der Platte speichern, solange sie steckt. Einrichten?
cli-setup-usb-impossible = Hier lassen sich keine USB-Sticks einrichten. Dafür braucht es ein Linux-Paket von Ferrosky.
cli-setup-usb-failed = Die USB-Sticks wurden nicht eingerichtet, der Grund steht oben. Alles andere ist eingestellt. Noch einmal versuchen: sudo ferrosky-usb on
cli-setup-pictures = Bilder: { $folder }

## ferrosky mcp config: what to do with the printed entry
cli-mcp-next-claude = Claude Desktop: Einstellungen > Entwickler > Konfiguration bearbeiten. Füge das ein (gibt es dort schon "mcpServers", nur den Eintrag "ferrosky") und starte Claude neu.
cli-mcp-next-claude-code = Führe diesen Befehl in einem Terminal aus:
cli-mcp-next-vscode = VS Code: Führe den Befehl "MCP: Open User Configuration" aus und füge das ein (gibt es dort schon "servers", nur den Eintrag "ferrosky").
cli-mcp-next-generic = Trage das in die MCP-Einstellungen deines Programms ein:

## ferrosky update
cli-update-no-source = Dieser Ferrosky-Build kennt noch keine Quelle für Aktualisierungen.
cli-update-current = Ferrosky ist aktuell.
cli-update-cannot = Diese Installation kann der Befehl nicht aktualisieren. Lade die neue Version hier:
cli-update-restarts = Ferrosky startet dabei neu. Eine laufende Aufnahme bricht ab.
cli-update-question = Jetzt installieren?
cli-update-unchanged = Nichts wurde geändert.
cli-update-downloading = Lade herunter ...
cli-update-installing = Installiere ...
cli-update-installed = Installiert: Ferrosky
cli-update-installer-runs = Das Installationsprogramm läuft jetzt und führt durch den Rest.
cli-update-needs-root = ferrosky update braucht Root-Rechte: sudo ferrosky update
cli-update-another = Es läuft schon eine andere Aktualisierung.

## ferrosky service
cli-service-installed = Eingerichtet: Ferrosky ({ $instance }) startet jetzt von selbst.
cli-service-removed = Entfernt: Ferrosky ({ $instance }) startet nicht mehr von selbst.
cli-service-refused = Kein systemweiter Dienst für { $daemon } eingerichtet: { $reason }. Wer diese Datei ersetzen kann, könnte sonst Programme mit den Rechten des Dienstes ausführen. { $remedy }
cli-service-windows-reason = Der Dienst muss unter "Programme" oder im Windows-Ordner installiert sein
cli-service-windows-remedy = Installiere Ferrosky mit dem Dienst-Installationsprogramm für alle Benutzer (MSI) und starte `ferrosky service install` aus dem Installationsordner, oder nutze `ferrosky service install --user` für eine Aufgabe bei deiner Anmeldung.
cli-service-unix-reason = Der Dienst und jeder Ordner darüber müssen root gehören und dürfen für andere nicht beschreibbar sein
cli-service-macos-remedy = Kopiere Ferrosky.app nach /Applications und übergib sie an root (`sudo chown -R root:wheel /Applications/Ferrosky.app`), oder nutze `ferrosky service install --user` für einen LaunchAgent.
cli-service-linux-remedy = Installiere das Debian-Paket von Ferrosky, das /usr/bin/ferroskyd und die Dienstdatei mitbringt, oder nutze `ferrosky service install --user`.

## ferrosky token
cli-token-created = Der Token '{ $name }' ({ $scope }) wurde erstellt. Er wird nur jetzt angezeigt:
cli-token-revoked = Token '{ $name }' widerrufen
cli-token-creating = Token auf { $url } erstellen
cli-token-listing = Tokens von { $url } auflisten
cli-token-revoking = Token auf { $url } widerrufen
cli-token-head-name = NAME
cli-token-head-scope = RECHTE
cli-token-head-prefix = BEGINNT MIT
cli-token-head-created = ERSTELLT
cli-token-head-expires = GÜLTIG BIS
cli-token-never = immer

## ferrosky password
cli-password-new = Neues Passwort (wird nicht angezeigt):
cli-password-repeat = Passwort wiederholen:
cli-password-rules = Das Passwort braucht mindestens 8 Zeichen.
cli-password-differs = Die beiden Eingaben sind verschieden. Noch einmal von vorn.
cli-password-not-set = Es wurde kein Passwort festgelegt
cli-password-no-terminal = Ohne Terminal kann nicht gefragt werden. Übergib das Passwort als eine Zeile auf der Standardeingabe: --stdin
cli-password-saved = Das neue Passwort gilt. Angemeldete Geräte bleiben angemeldet.

## ferrosky diagnostics
cli-diagnostics-requesting = Diagnosepaket von { $url } anfordern
cli-diagnostics-writing = { $path } schreiben
cli-diagnostics-saved = Diagnosepaket ({ $bytes } Bytes) gespeichert in { $path }

## ferrosky solvers
cli-solvers-reading = Plate-Solving-Status von { $url } lesen
cli-solvers-removing = Skyshot-Index von { $url } entfernen
cli-solvers-removed = Skyshot-Index { $package } entfernt
cli-solvers-starting = Installation des Skyshot-Index auf { $url } starten
cli-solvers-installing = Installiere den Skyshot-Index { $package } auf { $url } (Auftrag { $job }). Die Indexdaten von Skyshot sind nur für nicht kommerzielle Nutzung, siehe https://skyshot.app/downloads/. Strg+C bricht ab, beim nächsten Installieren geht der Download weiter.
cli-solvers-installed = Skyshot-Index { $package } installiert
cli-solvers-ready = Bereite Solver: { $solvers }
cli-solvers-none = keine
cli-solvers-not-installed = nicht installiert
cli-solvers-installing-state = wird installiert: { $package } ({ $phase }, { $done } von { $total })
cli-solvers-ready-state = bereit
cli-solvers-error = Fehler: { $message }
cli-solvers-in-use = installiert, in Benutzung
cli-solvers-installed-mark = installiert
cli-solvers-partial = teilweise geladen
cli-solvers-available = verfügbar
cli-solvers-package = { $package } { $download } Download, { $disk } auf der Platte, Bildfeld { $min } bis { $max } Grad  [{ $mark }]
cli-solvers-last-failed = Letzte Installation fehlgeschlagen: { $error }
cli-phase-download = Download
cli-phase-verify = Prüfung
cli-phase-extract = Entpacken
cli-phase-finalize = Abschluss

## ferrosky plugin (Plugins installieren, auflisten und starten)
cli-plugin-listing = Plugins von { $url } auflisten
cli-plugin-reading = Plugin { $id } von { $url } lesen
cli-plugin-reading-catalogue = Plugin-Katalog von { $url } lesen
cli-plugin-reading-log = Protokoll des Plugins { $id } von { $url } lesen
cli-plugin-installing = Plugin auf { $url } installieren
cli-plugin-updating = Plugin { $id } auf { $url } aktualisieren
cli-plugin-rolling-back = Plugin { $id } auf { $url } auf die vorige Version zurücksetzen
cli-plugin-removing = Plugin { $id } auf { $url } entfernen
cli-plugin-switching = Plugin { $id } auf { $url } umschalten
cli-plugin-source-missing = Gib --id (aus dem Katalog) oder --archive an.
cli-plugin-asks = Ferrosky fragt nach den Rechten des Plugins (Auftrag { $job }). Beantworte die Frage in der App oder starte den Befehl erneut mit --accept-permissions. Strg+C bricht ab.
cli-plugin-installed = Installiert: { $plugin }
cli-plugin-updated = Aktualisiert: { $plugin }
cli-plugin-rolled-back = Zurückgesetzt: { $plugin }
cli-plugin-removed = Entfernt: { $plugin }
cli-plugin-enabled = Eingeschaltet: { $id } { $version } ({ $state })
cli-plugin-disabled = Ausgeschaltet: { $id } { $version } ({ $state })
cli-plugin-starting = Wird gestartet: { $id } { $version } ({ $state })
cli-plugin-stopped = Angehalten: { $id } { $version } ({ $state })
cli-plugin-runs = Zustand: läuft
cli-plugin-start-failed = Zustand: fehlgeschlagen{ $why }; siehe `ferrosky plugin logs { $id }`
cli-plugin-not-enabled = Zustand: angehalten (nicht eingeschaltet)
cli-plugin-still = Zustand: noch immer { $state }{ $why }; siehe `ferrosky plugin logs { $id }`
cli-plugin-state-stopped = angehalten
cli-plugin-state-starting = startet
cli-plugin-state-running = läuft
cli-plugin-state-stopping = hält an
cli-plugin-state-failed = fehlgeschlagen
cli-plugin-trust-official = offiziell
cli-plugin-trust-catalogue = Katalog
cli-plugin-trust-unlisted = nicht gelistet
cli-plugin-is-enabled = eingeschaltet
cli-plugin-is-disabled = ausgeschaltet
cli-plugin-in-use = in Benutzung
cli-plugin-none = Keine Plugins installiert
cli-plugin-nothing = keine
cli-plugin-yes = ja
cli-plugin-no = nein
cli-plugin-info-state = Zustand: { $state }{ $why }
cli-plugin-info-trust = Vertrauen: { $trust }; { $enabled }
cli-plugin-info-in-use = Wird von einer Sequenz benutzt
cli-plugin-info-previous = Vorige Version: { $version }
cli-plugin-info-licence = Lizenz: { $licence }; { $repository }
cli-plugin-info-scope = Rechte: { $scope }; Geräte verlangt: { $requested }, erlaubt: { $granted }
cli-plugin-info-access = Netzwerk: { $network }; Bildstrom: { $frames }
cli-plugin-info-adds = Schritte: { $instructions }; Auslöser: { $triggers }; Ansichten: { $panels }
cli-plugin-no-catalogue = Auf diesem Ferrosky liegt noch kein Plugin-Katalog.
cli-plugin-catalogue-of = Katalog vom { $date }
cli-plugin-catalogue-unverified = Katalog vom { $date } (nicht geprüft)
cli-plugin-no-release = keine passende Version
cli-plugin-has-version = installiert: { $version }
