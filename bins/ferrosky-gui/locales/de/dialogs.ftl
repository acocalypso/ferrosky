## Dialogs: diagnostics bundle, About, remote connection and access password.

## Diagnostics bundle

dialogs-diagnostics-bundle = Diagnosepaket
dialogs-diagnostics-intro = Erstellt ein ZIP-Archiv mit Version und Systeminformationen von Ferrosky, Konfiguration, aktivem Profil, Geräte- und Guiding-Zustand, allem, was in den letzten Tagen passiert ist, der letzten Sequenz, Sitzungsberichten, Logs und Absturzberichten von Ferrosky und dieser App. Das Paket vor dem Weitergeben mit einem Fehlerbericht prüfen.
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

## Remote connection

dialogs-remote-connection = Remote-Verbindung
dialogs-remote-saved = Gespeicherte Verbindungen
dialogs-remote-connect = Verbinden
dialogs-remote-forget = Entfernen
    .tooltip = Zugang dieses Rechners dort widerrufen und hier löschen
dialogs-remote-find = Computer mit Ferrosky im Netzwerk suchen
dialogs-remote-none-found = Kein Ferrosky gefunden. Gib unten eine Adresse ein.
dialogs-remote-address = Adresse des Computers
dialogs-remote-remember = Verbindung auf diesem Rechner speichern
dialogs-remote-address-missing = Wähle einen gefundenen Computer oder gib seine Adresse ein.
dialogs-remote-next = Weiter
dialogs-remote-check-again = Erneut prüfen
dialogs-remote-first-password = Hier ist noch kein Passwort festgelegt. Wähle jetzt eins: Damit meldet sich jedes weitere Gerät an.
dialogs-remote-sign-in = Anmelden
dialogs-remote-set-and-connect = Passwort festlegen und verbinden
dialogs-remote-not-admin = Dafür musst du als Administrator verbunden sein.
dialogs-remote-unreachable = Ferrosky ist nicht erreichbar ({ $error }).
dialogs-remote-not-ferrosky = Unter dieser Adresse antwortet kein Ferrosky.
dialogs-remote-too-old = Das Ferrosky unter dieser Adresse ist älter als dieses Programm und kennt noch kein Passwort. Aktualisiere es.
dialogs-remote-daemon-changed = Nicht angemeldet: Unter dieser Adresse antwortet jetzt ein anderes Ferrosky.
dialogs-remote-not-revoked = Auf diesem Rechner entfernt, aber der Zugang gilt dort noch ({ $error }). Widerrufe ihn in der Liste der Zugänge jenes Computers.
dialogs-remote-not-remembered = Die Verbindung konnte nicht gespeichert werden. { $error }

## Access password

dialogs-password = Passwort
dialogs-password-new = Neues Passwort
dialogs-password-repeat = Passwort wiederholen
dialogs-password-show = Passwort anzeigen
dialogs-password-missing = Gib das Passwort ein.
dialogs-password-rules = Wähle mindestens 8 Zeichen.
dialogs-password-repeat-missing = Gib das Passwort noch einmal ein.
dialogs-password-differs = Die beiden Eingaben sind verschieden.
dialogs-password-title = Zugriffspasswort
dialogs-password-purpose = Damit meldet sich jedes weitere Gerät an, zum Beispiel dein Handy.
dialogs-password-set = Passwort festlegen
dialogs-password-change = Zugriffspasswort festlegen oder ändern
dialogs-password-saved = Das neue Passwort gilt. Angemeldete Geräte bleiben angemeldet.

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
dialogs-access-confirm = Das Gerät oder die App verliert den Zugang sofort und muss sich neu anmelden.
dialogs-access-confirm-revoke = Zugang widerrufen
dialogs-access-keep = Behalten
dialogs-remote-forget-ask = Diese Verbindung entfernen? Dort wird der Zugang dieses Rechners widerrufen. Beim nächsten Mal brauchst du wieder das Passwort.
dialogs-remote-forget-confirm = Entfernen und widerrufen
dialogs-remote-forget-keep = Verbindung behalten
