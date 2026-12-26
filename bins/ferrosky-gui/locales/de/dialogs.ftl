## Dialogs: diagnostics bundle, About and remote pairing.

## Diagnostics bundle

dialogs-diagnostics-bundle = Diagnosepaket
dialogs-diagnostics-intro = Erstellt ein ZIP-Archiv mit Version und Systeminformationen von Ferrosky, Konfiguration, aktivem Profil, Geräte- und Guiding-Zustand, letzten Aufträgen und Ereignissen, Logs und Absturzberichten. Das Paket vor dem Weitergeben mit einem Fehlerbericht prüfen.
dialogs-diagnostics-privacy = Der API-Tokenspeicher wird nicht aufgenommen. Erkannte Zugangsdaten werden maskiert und das Benutzerverzeichnis durch ~ ersetzt. Den genauen Standort nur bei Bedarf einschließen.
dialogs-diagnostics-days = Logs der letzten Tage
dialogs-diagnostics-guide-logs = Guiding-Logs
dialogs-diagnostics-incidents = Archive der 3 neuesten Guiding-Vorfälle
dialogs-diagnostics-location = Genauen Standort einschließen
dialogs-diagnostics-creating = Wird erstellt ...
dialogs-diagnostics-create = Erstellen
    .tooltip = Speichert das ZIP-Archiv im Download-Ordner
dialogs-diagnostics-connect-first = Zuerst mit Ferrosky verbinden.
dialogs-diagnostics-saved = Gespeichert unter { $path }
dialogs-diagnostics-open-folder = Ordner öffnen
dialogs-diagnostics-listing = Inhalt wird aufgelistet ...
dialogs-diagnostics-contents =
    { $count ->
        [one] Inhalt: { $count } Datei, { $size } vor der Komprimierung
       *[other] Inhalt: { $count } Dateien, { $size } vor der Komprimierung
    }
dialogs-diagnostics-size-estimated = etwa { $size }
dialogs-diagnostics-redactions = Was unkenntlich gemacht wird
dialogs-diagnostics-write-failed = { $path } konnte nicht geschrieben werden: { $error }
dialogs-diagnostics-open-folder-failed = Der Ordner konnte nicht geöffnet werden: { $error }

## About Ferrosky

dialogs-about-tagline = Aufnahmesuite für die Astrofotografie
dialogs-about-gui-version = GUI-Version { $version }
dialogs-about-daemon-version = Ferrosky auf dem verbundenen Computer: Version { $version } (API { $api }, { $profile }-Build)
dialogs-about-daemon-version-commit = Ferrosky auf dem verbundenen Computer: Version { $version } (API { $api }, { $profile }-Build, Commit { $commit })
dialogs-about-daemon-host = Verbundener Computer: { $os }/{ $arch }, Instanz { $instance }
dialogs-about-not-connected = Mit keinem Computer verbunden
dialogs-about-licence = Lizenz: MPL-2.0

## Remote connection and pairing

dialogs-remote-connection = Remote-Verbindung
dialogs-pairing-saved = Gespeicherte Verbindungen
dialogs-pairing-connect = Verbinden
dialogs-pairing-forget = Entfernen
    .tooltip = Zugang dieses Rechners dort widerrufen und hier löschen
dialogs-pairing-find = Computer mit Ferrosky im Netzwerk suchen
dialogs-pairing-none-found = Kein Ferrosky gefunden. Unten eine Adresse eingeben.
dialogs-pairing-address = Adresse des Computers
dialogs-pairing-code = Kopplungscode oder -link
dialogs-pairing-client-name = Name dieses Clients
dialogs-pairing-client-name-invalid = 1 bis 25 UTF-8-Bytes ohne Steuerzeichen verwenden. Umlaute zählen als zwei Bytes.
dialogs-pairing-remember = Verbindung auf diesem Rechner speichern
dialogs-pairing-http-warning = HTTP überträgt Code und Token unverschlüsselt. Wer mitliest, kann die Verbindung übernehmen. Außerhalb eines vertrauenswürdigen Netzes HTTPS oder einen privaten Tunnel verwenden.
dialogs-pairing-pair = Koppeln und verbinden
dialogs-pairing-create-code = Code für das verbundene Ferrosky erstellen
dialogs-pairing-expires = Gültig bis { $time }
dialogs-pairing-link = Kopplungslink
dialogs-pairing-copy = Kopieren
dialogs-pairing-no-tls = Ohne TLS werden Code und Client-Token im Klartext übertragen.
dialogs-pairing-expired = Der Kopplungscode ist abgelaufen.
dialogs-pairing-not-admin = Als Administrator mit Ferrosky verbinden.
dialogs-pairing-unreachable = Ferrosky ist nicht erreichbar ({ $error }).
dialogs-pairing-not-ferrosky = Unter dieser Adresse antwortet kein Ferrosky.
dialogs-pairing-bad-code = Den auf dem Rechner angezeigten Kopplungscode eingeben oder den Kopplungslink einfügen.
dialogs-pairing-not-paired = Nicht gekoppelt: { $error }.
dialogs-pairing-daemon-changed = Nicht gekoppelt: Ferrosky hat sich während der Kopplung geändert.
dialogs-pairing-not-revoked = Auf diesem Rechner entfernt, aber Ferrosky hat das Token nicht widerrufen ({ $error }). Den `pair-`-Eintrag in der Zugangsliste von Ferrosky widerrufen.
dialogs-pairing-not-remembered = Die Verbindung konnte nicht gespeichert werden. { $error }

## Zugangstoken des verbundenen Daemons

dialogs-access-show = Zugänge zu diesem Ferrosky anzeigen
dialogs-access-title = Zugänge zu diesem Ferrosky
dialogs-access-read = Nur ansehen
dialogs-access-control = Steuern
dialogs-access-admin = Administrator
dialogs-access-created = seit { $date }
dialogs-access-expires = bis { $date }
dialogs-access-expired = abgelaufen { $date }
dialogs-access-revoke = { $name } widerrufen
dialogs-access-confirm = Das Gerät oder die App verliert den Zugang sofort und muss neu gekoppelt werden.
dialogs-access-confirm-revoke = Zugang widerrufen
dialogs-access-keep = Behalten
