## platform: Benachrichtigungen, Standort und Zeit, Planetarium-Ziel, Live-Stack, MCP-Adresse

platform-cancel = Abbrechen
platform-copied = Kopiert.
platform-loading = Wird geladen ...
platform-working = Wird ausgeführt ...
platform-retry = Erneut versuchen
platform-keep-as-is = So lassen
platform-connect-first = Zuerst mit Ferrosky verbinden.
platform-tab-notifications = Benachrichtigungen
platform-capture-frames = Aufnahmen
platform-capture-live = Live-Stack

## Notifications

platform-notify-intro = Ferrosky schickt dir eine kurze Nachricht aufs Handy, wenn etwas deine Aufmerksamkeit braucht: eine fertige oder fehlgeschlagene Sequenz, ein verlorenes Gerät, ein unsicherer Himmel. Zugangsdaten speichert Ferrosky, sie werden nie wieder angezeigt.
platform-notify-unavailable = Dieses Ferrosky kann keine Benachrichtigungen senden. Aktualisiere es, um sie zu nutzen.
platform-notify-channels = Kanäle
platform-notify-no-channels = Noch kein Kanal. Lege einen an, um Nachrichten zu bekommen, während du schläfst.
platform-notify-add = Kanal hinzufügen
platform-notify-add-title = Benachrichtigungskanal hinzufügen
platform-notify-edit-title = Benachrichtigungskanal bearbeiten
platform-notify-edit = Bearbeiten
platform-notify-delete = Löschen
platform-notify-keep = Kanal behalten
platform-notify-delete-title = Diesen Kanal löschen?
platform-notify-delete-body = Nachrichten an { $channel } enden sofort. Die gespeicherten Geheimnisse werden mit gelöscht.
platform-notify-save = Kanal speichern
platform-notify-test = Test senden
platform-notify-test-hint = Sendet eine Testnachricht an diesen Kanal und zeigt, ob sie angekommen ist.
platform-notify-testing = Testnachricht an { $channel } wird gesendet ...
platform-notify-test-ok = Die Testnachricht ist bei { $channel } angekommen.
platform-notify-enabled = An
platform-notify-disabled = Aus
platform-notify-enabled-check = Nachrichten an diesen Kanal senden
platform-notify-name = Name
platform-notify-name-invalid = Gib einen Namen mit 1 bis 64 Zeichen ein.
platform-notify-required = Dieses Feld ist erforderlich.
platform-notify-kind = Dienst
platform-notify-server = Server
platform-notify-server-hint = https://ntfy.sh
platform-notify-topic = Thema
platform-notify-token = Zugangstoken (optional)
platform-notify-api-url = API-Adresse (optional)
platform-notify-api-url-hint = https://api.pushover.net
platform-notify-app-token = Anwendungstoken
platform-notify-user-key = Benutzerschlüssel
platform-notify-device = Gerätename (optional)
platform-notify-webhook-url = Webhook-Adresse
platform-notify-secret-kept = Gesetzt. Leer lassen, um es zu behalten.
platform-notify-secret-clear = Gespeicherten Wert löschen
platform-notify-rules = Regeln
platform-notify-rules-hint = Jeder Kanal wählt seine Regeln beim Bearbeiten.
platform-notify-rule-channels = { $count ->
    [one] 1 Kanal
   *[other] { $count } Kanäle
}
platform-notify-deliveries = Letzte Zustellungen
platform-notify-counters = Seit dem Start von Ferrosky: { $delivered } zugestellt, { $failed } fehlgeschlagen, { $coalesced } zusammengefasst, { $dropped } verworfen.
platform-notify-no-deliveries = Es wurde noch nichts gesendet.
platform-notify-delivered = Zugestellt
platform-notify-failed = Fehlgeschlagen
platform-rule-sequence-finished = Sequenz beendet
platform-rule-sequence-failed = Sequenz fehlgeschlagen
platform-rule-job-failed = Ein Auftrag ist fehlgeschlagen
platform-rule-device-lost = Ein Gerät ging verloren
platform-rule-safety-unsafe = Der Himmel ist unsicher geworden
platform-rule-guiding-lost = Das Guiding hat den Stern verloren
platform-rule-flip-failed = Meridianwechsel fehlgeschlagen
platform-rule-prompt-opened = Ferrosky fragt nach deiner Eingabe
platform-rule-save-failed = Ein Bild konnte nicht gespeichert werden
platform-rule-session-report = Sitzungsbericht am Ende der Nacht

## Session reports

platform-report-title = Sitzungsberichte
platform-report-hint = Ein Bericht pro Nacht: Aufnahmen und Belichtung je Ziel und Filter, Guiding, Fokusläufe und Störungen.
platform-report-close = Sitzung jetzt abschließen
platform-report-close-hint = Schreibt den Bericht der offenen Sitzung. Mit der nächsten Aufnahme beginnt eine neue.
platform-report-closed = Der Sitzungsbericht wurde geschrieben.
platform-report-none = Noch kein Bericht. Der erste erscheint, wenn eine Sequenz endet.
platform-report-line = { $images } Bilder, { $exposure } Belichtung, { $reason }. { $targets }
platform-report-open = Bericht öffnen
platform-report-view = Sitzungsbericht
platform-report-send = An Kanäle senden
platform-report-send-hint = Sendet eine Zusammenfassung an jeden aktiven Kanal.
platform-report-sent = An { $delivered } Kanäle zugestellt, { $failed } fehlgeschlagen.
platform-close-finished = Sequenz beendet
platform-close-failed = Sequenz fehlgeschlagen
platform-close-stopped = Sequenz gestoppt
platform-close-manual = von Hand abgeschlossen
platform-close-dawn = bei Morgendämmerung abgeschlossen

## Site and time

platform-site-title = Position übernehmen
platform-site-current = Zurzeit: Breite { $latitude }°, Länge { $longitude }°, Höhe { $elevation } m
platform-site-use-gnss = Ort von GNSS übernehmen
platform-site-use-planetarium = Ort vom Planetarium übernehmen
platform-site-changed = Ort aktualisiert, { $distance } km vom alten entfernt: Breite { $latitude }, Länge { $longitude }.
platform-site-unchanged = Der Ort hatte schon diese Position.
platform-far-title = Ort weit verschieben?
platform-far-body = Der neue Ort ist { $distance } km vom aktuellen entfernt (Grenze { $limit } km). Eine falsche Position verschiebt alle Höhen und Aufgangszeiten. Übernimm ihn nur, wenn sich der Ort wirklich geändert hat.
platform-far-apply = Neuen Ort übernehmen
platform-gnss-title = GNSS-Empfänger
platform-gnss-off = Aus
platform-gnss-searching = Suche
platform-gnss-fix = Fix
platform-gnss-error = Fehler
platform-gnss-waiting = Warte auf den ersten Fix. Der Empfänger braucht freie Sicht zum Himmel.
platform-gnss-position = Letzter Fix: Breite { $latitude }, Länge { $longitude }, Höhe { $elevation } m.
platform-gnss-satellites = { $count ->
    [one] 1 Satellit
   *[other] { $count } Satelliten
}
platform-gnss-age = Alter des Fix: { $age }
platform-gnss-reason-host-invalid = Die gpsd-Adresse ist ungültig.
platform-gnss-reason-connect-failed = Der Empfänger ist nicht erreichbar.
platform-gnss-reason-device-not-found = An den seriellen Anschlüssen wurde kein Empfänger gefunden.
platform-gnss-reason-link-lost = Die Verbindung zum Empfänger ist abgebrochen.
platform-gnss-reason-no-fix = Der Empfänger sendet noch keine Position.
platform-time-title = Uhr von Ferrosky
platform-time-now = Zeit von Ferrosky { $utc }, Uhr { $source }.
platform-time-source-system = des Computers
platform-time-source-offset = mit Korrektur
platform-time-offset = Die Uhr von Ferrosky weicht { $offset } s von der Uhr des Computers ab. Die Korrektur geht beim Neustart von Ferrosky verloren.
platform-time-last-sync = Letzter Abgleich { $at }.
platform-time-hint = Ohne Internet kann die Uhr des Computers Minuten danebenliegen. Stelle die Uhr von Ferrosky vor der Aufnahme, damit Dateizeiten und Himmel stimmen.
platform-time-from-device = Von diesem Computer stellen
platform-time-from-gnss = Von GNSS stellen
platform-time-gnss-needs-fix = Braucht einen GNSS-Fix.
platform-time-applied-host = Die Uhr des Computers wurde gestellt ({ $delta } s).
platform-time-applied-offset = Die Uhr von Ferrosky läuft jetzt mit einer Korrektur von { $offset } s (sie ging { $delta } s nach).
platform-time-applied-none = Nichts geändert: Die Uhren unterscheiden sich nur um { $delta } s.
platform-time-fallback = Die Uhr des Computers lässt sich von hier nicht stellen, daher nutzt Ferrosky eine Korrektur.
platform-clock-ahead = Die Uhr von Ferrosky geht { $time } vor. Dann stimmen Dateizeiten und Goto nicht.
platform-clock-behind = Die Uhr von Ferrosky geht { $time } nach. Dann stimmen Dateizeiten und Goto nicht.
platform-clock-minutes = { $n } min
platform-clock-hours = { $n } h
platform-clock-days = etwa { $n } Tage
platform-clock-later = Später
platform-force-title = Während einer Aufnahme abgleichen?
platform-force-body = Eine Belichtung oder Sequenz läuft. Eine Änderung der Uhr kann die Zeitstempel der laufenden Bilder verschieben.
platform-force-apply = Trotzdem abgleichen

## Planetarium target

platform-planetarium-title = Vom Planetarium
platform-planetarium-intro = Liest das Objekt, das du in deinem Planetariumsprogramm ausgewählt hast. Im Hintergrund läuft nichts.
platform-planetarium-program = Programm
platform-planetarium-preferred = Bevorzugtes Programm des Profils
platform-planetarium-get = Ziel vom Planetarium holen
platform-planetarium-asking = Das Planetarium wird gefragt ...
platform-planetarium-centre = Mitte der Karte
platform-planetarium-rotation = Drehung { $rotation }° aus dem Bildfeldrahmen.
platform-planetarium-no-frame = Das Programm zeigt keinen Bildfeldrahmen, daher gibt es keine Drehung.
platform-planetarium-no-rotation = Dieses Programm meldet keine Drehung.
platform-planetarium-match = Katalogtreffer: { $object } ({ $separation } Bogenminuten entfernt).
platform-planetarium-no-match = Kein Katalogobjekt innerhalb von 1 Bogenminute.

## Live stack

platform-live-sessions = Live-Stack-Sitzungen
platform-live-intro = Stapelt die Bilder, die die Kamera während der Nacht speichert. Eine Sitzung ist ein Stack je Ziel und Filter.
platform-live-none = Noch keine Sitzung. Starte eine vor dem ersten Bild.
platform-live-any = alle
platform-live-session-line = { $target }, Filter { $filter }, { $frames } Bilder
platform-live-new = Neue Sitzung
platform-live-target = Ziel
platform-live-filter = Filter
platform-live-binning = Binning
platform-live-combine = Kombination
platform-live-mean = Mittelwert
platform-live-kappa = Kappa-Sigma
platform-live-start = Sitzung starten
platform-live-start-hint = Stapelt jedes gespeicherte Light, das zu Ziel und Filter passt. Leere Felder passen auf alle.
platform-live-waiting = Wartet auf ein Bild
platform-live-running = Stapelt
platform-live-stopped = Gestoppt
platform-live-failed = Fehlgeschlagen
platform-live-stack = Stack
platform-live-frames = Bilder
platform-live-rejected = Verworfen
platform-live-dropped = Übersprungen
platform-live-reasons = Nicht gestapelt:
platform-live-reason-too-few-stars = Zu wenige Sterne
platform-live-reason-no-match = Sternmuster passt nicht
platform-live-reason-hfr = Sterne zu unscharf
platform-live-reason-geometry = Andere Bildgröße
platform-live-reason-unreadable = Datei nicht lesbar
platform-live-reason-memory = Zu wenig Arbeitsspeicher
platform-live-reason-other = Anderer Grund
platform-live-memory = Speicher: { $used } für diesen Stack, { $total } von { $budget } belegt.
platform-live-no-stack = Die Vorschau erscheint mit dem ersten gestapelten Bild.
platform-live-preview-loading = Vorschau wird geladen ...
platform-live-preview-alt = Gestreckter Live-Stack
platform-live-stop = Stoppen
platform-live-stop-title = Diese Sitzung stoppen?
platform-live-stop-body = Beim Stoppen wird der Stack aus dem Speicher entfernt. Speichere ihn vorher, wenn du ihn behalten willst.
platform-live-keep-running = Weiter stapeln
platform-live-restart = Neu starten
platform-live-save = Stack speichern
platform-live-save-hint = Schreibt den Stack als FITS und legt ihn als Bild an.
platform-live-saved = { $images } Bilder aus { $frames } Aufnahmen gespeichert.
platform-live-stopped-note = Die Sitzung wurde gestoppt und ihr Stack freigegeben.
platform-live-started-note = Die Sitzung läuft.
platform-live-removed-note = Die Sitzung wurde entfernt.
platform-live-remove = Entfernen
platform-live-remove-title = Diese Sitzung entfernen?
platform-live-remove-body = Die Sitzung und ihr Stack verschwinden. Gespeicherte Bilder bleiben.
platform-live-keep = Sitzung behalten
platform-live-composite = RGB-Komposit
platform-live-composite-hint = Verbindet bis zu drei Mono-Stacks gleicher Größe zu einem Farbbild.
platform-live-composite-need = Braucht zwei Mono-Sitzungen, zum Beispiel eine je Filter.
platform-live-composite-none = keine
platform-live-composite-build = Komposit erzeugen
platform-live-composite-alt = RGB-Komposit der Live-Stacks
platform-live-red = Rot
platform-live-green = Grün
platform-live-blue = Blau

## MCP

platform-mcp-title = KI-Programme (MCP)
platform-mcp-intro = KI-Programme wie Claude oder VS Code können Ferrosky ansehen und auf Wunsch bedienen: Sie beantworten Fragen zur Nacht, planen Ziele oder starten eine Sequenz.
platform-mcp-enabled = KI-Programme dürfen sich verbinden.
platform-mcp-disabled = Kein KI-Programm kann sich verbinden.
platform-mcp-turn-on = Einschalten
platform-mcp-turn-off = Ausschalten
platform-mcp-not-installed = Diese Installation von Ferrosky enthält keine Schnittstelle für KI-Programme.
platform-mcp-unsupported = Das verbundene Ferrosky ist älter als dieses Programm und hat diesen Schalter noch nicht. Bitte aktualisieren.
platform-mcp-rights = Was KI-Programme dürfen
platform-mcp-scope = Programme auf diesem Computer dürfen
platform-mcp-scope-help = Gilt ohne Zugangstoken. Programme auf anderen Computern brauchen immer ein Token.
platform-mcp-scope-read = Nur ansehen
platform-mcp-scope-control = Ansehen und steuern
platform-mcp-scope-admin = Alles, auch Einstellungen
platform-mcp-scope-warning = Ein KI-Programm kann damit die Montierung bewegen und Aufnahmen starten.
platform-mcp-tools-sequencer = Sequenzen Schritt für Schritt bauen
platform-mcp-tools-sequencer-hint = Ein Werkzeug für jeden Baustein einer Sequenz.
platform-mcp-tools-operations = Jede Funktion von Ferrosky als eigenes Werkzeug
platform-mcp-tools-operations-hint = Nur für große KI-Modelle: Die lange Liste macht kleine Modelle langsam und ungenau.
platform-mcp-connect = Programm verbinden
platform-mcp-client = Programm
platform-mcp-generic = Anderes
platform-mcp-command-hint = Dieser Befehl zeigt die fertige Einstellung für das Programm. Führe ihn in einem Terminal aus.
platform-mcp-copy-command = Befehl für { $client } kopieren
platform-mcp-address = Adresse
platform-mcp-copy-address = Adresse kopieren
platform-mcp-token-hint = Für andere Computer brauchst du ein Token: Remote-Verbindung, Zugänge anzeigen.

## Weboberfläche

platform-web-title = Webserver
platform-web-intro = Die Weboberfläche zeigt Ferrosky im Browser, zum Beispiel auf dem Handy am Teleskop. Sie ist optional: Dieses Programm funktioniert auch ohne sie.
platform-web-on = Der Webserver ist eingeschaltet.
platform-web-off = Der Webserver ist ausgeschaltet.
platform-web-turn-on = Webserver einschalten
platform-web-turn-off = Webserver ausschalten
platform-web-off-hint = Das Ausschalten trennt alle Geräte, die über den Webserver verbunden sind.
platform-web-not-installed = Die Weboberfläche ist mit diesem Ferrosky nicht installiert.
platform-web-network = Andere Geräte im Netzwerk zulassen (Handy, Tablet)
platform-web-network-hint = Ohne diese Freigabe kann nur der Computer mit Ferrosky die Weboberfläche öffnen.
platform-web-network-hint-windows = Ohne diese Freigabe kann nur dieser Computer die Weboberfläche öffnen. Windows fragt eventuell einmal, ob ferroskyd erreichbar sein darf: für private Netzwerke zulassen.
platform-web-network-always = Die Konfiguration von Ferrosky lässt Verbindungen aus dem Netzwerk bereits zu.
platform-web-network-busy = Netzwerkzugriff wird geändert ...
platform-web-network-error = Andere Geräte können sich nicht verbinden: { $error }
platform-web-here = Auf diesem Computer
platform-web-here-hint = Öffnet die Weboberfläche im Browser dieses Computers.
platform-web-here-hint-remote = Öffnet die Weboberfläche im Browser dieses Computers. Dort meldest du dich mit dem Passwort an.
platform-web-password-first = Lege zuerst das Passwort fest.
platform-web-password-busy = Passwort wird festgelegt ...
platform-web-open-browser = Im Browser öffnen
platform-web-devices = Handy oder Tablet
platform-web-address = Adresse
platform-web-address-help = Wähle das Netzwerk, in dem das Handy ist.
platform-web-copy = Adresse kopieren
platform-web-qr-show = QR-Code anzeigen
platform-web-qr-hide = QR-Code ausblenden
platform-web-qr-hint = Scanne ihn mit der Kamera des Handys und melde dich dort mit dem Passwort an.
platform-web-qr-alt = QR-Code für die Weboberfläche
platform-web-qr-failed = Die Adresse ist zu lang für einen QR-Code. Kopiere stattdessen die Adresse.
platform-web-plain-http = Ohne HTTPS läuft die Verbindung unverschlüsselt. Nutze sie nur in deinem eigenen Netz.
platform-web-unsupported = Dieses Ferrosky ist älter als dieses Programm und hat keinen Schalter für die Weboberfläche. Aktualisiere es.

## Updates

platform-update-available = Ferrosky { $version } ist verfügbar
platform-update-connected = Verbundener Computer: { $title }
platform-update-here = Dieses Programm: { $title }
platform-update-installed = Installiert ist { $version }.
platform-update-published = Veröffentlicht am { $date }.
platform-update-published-size = Veröffentlicht am { $date }. Download: { $size }.
platform-update-current = Ferrosky ist aktuell.
platform-update-checked = Zuletzt geprüft: { $date }
platform-update-check = Jetzt prüfen
platform-update-check-here = Dieses Programm: jetzt prüfen
platform-update-install = { $version } installieren
platform-update-downloading = Wird heruntergeladen und geprüft ...
platform-update-installing = Wird installiert ...
platform-update-restarting = Ferrosky startet dabei neu. Die Verbindung kommt von selbst wieder.
platform-update-reopen = Schließe dieses Programm und öffne es wieder, damit es zur neuen Version passt.
platform-update-by-hand = Das Fenster mit der neuen Version ist offen. Beende dieses Programm und ziehe Ferrosky dort in den Ordner Programme.
platform-update-last-installed = Am { $date } von { $from } auf { $version } aktualisiert.
platform-update-last-went-back = Version { $version } ist am { $date } nicht gestartet. { $from } läuft wieder mit deinen Einstellungen.
platform-update-last-failed = Die Aktualisierung auf { $version } ist am { $date } fehlgeschlagen.
platform-update-how-app = Öffne Ferrosky auf dem anderen Computer. Das Programm dort installiert die Aktualisierung.
platform-update-how-command = Führe auf dem Computer mit Ferrosky diesen Befehl mit Administratorrechten aus: ferrosky update
platform-update-how-manual = Dieses Ferrosky wurde von Hand installiert. Lade die neue Version herunter und ersetze die alte.
platform-update-here-unsupported = Dieses Programm kann sich nicht selbst aktualisieren. Lade eine neue Version von Hand herunter.
platform-update-unsupported = Das verbundene Ferrosky ist zu alt, um selbst nach Aktualisierungen zu sehen. Aktualisiere es auf seinem Computer.
platform-update-page = Download-Seite öffnen
platform-update-changes = Was ist neu
platform-update-channel = Versionen
platform-update-channel-stable = Stabil
platform-update-channel-beta = Beta
platform-update-channel-hint = Stabil bietet nur fertige Versionen an. Beta bietet auch Vorabversionen an: neuer, aber weniger getestet.
platform-update-daily = Einmal am Tag nach einer neuen Version sehen
platform-update-daily-hint = Liest eine Datei von der Release-Seite und sendet nichts über dich oder deine Ausrüstung. Ohne deine Bestätigung wird nichts installiert.
platform-update-ask = Ferrosky { $version } installieren?
platform-update-ask-daemon = Ferrosky lädt die neue Version herunter, prüft sie und startet neu. Die Geräte sind dabei kurz getrennt. Startet die neue Version nicht, kommt die alte mit deinen Einstellungen zurück.
platform-update-ask-windows = Ferrosky lädt die neue Version herunter, prüft sie und schließt sich. Windows fragt nach deiner Erlaubnis. Danach öffnet sich Ferrosky wieder.
platform-update-ask-mac = Ferrosky lädt die neue Version herunter, prüft sie und öffnet sie im Finder. Dort ziehst du sie in den Ordner Programme.
platform-update-ask-appimage = Ferrosky lädt die neue Version herunter, prüft sie und startet neu. Die alte Datei bleibt daneben liegen.
platform-update-ask-command = Das System fragt nach deinem Passwort. Danach lädt Ferrosky die neue Version herunter, installiert sie und startet neu.
platform-update-news = Ferrosky { $version } ist verfügbar.
platform-update-view = Ansehen
platform-update-later = Nicht jetzt
