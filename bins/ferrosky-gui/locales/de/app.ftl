## app

app-current-this-computer = diesen Computer
app-link-this-computer = dieser Computer
app-not-connected = Nicht verbunden
app-night-brightness = Nachthelligkeit
app-dims-every-red-image-viewer-lower-it-as = Dimmt alle Rottöne und die Bildanzeige. Verringere den Wert, während sich deine Augen anpassen.
app-plate-solving = Plate Solving
app-reduce-motion = Bewegung reduzieren
app-go-capture = Zur Aufnahme
app-starting = Startet
app-offline = Offline
app-connected = Verbunden
app-connecting = Verbindet
app-choose-connection = Verbindung wählen
app-exposing = belichtet
app-centering = zentriert
app-moving = bewegt sich
app-active = aktiv

app-read-interface-failed = Die Oberflächeneinstellungen konnten nicht gelesen werden ({ $error }).
app-read-workstation-failed = Die Arbeitsplatzeinstellungen konnten nicht gelesen werden ({ $error }).
app-save-workstation-failed = Die Arbeitsplatzeinstellungen konnten nicht gespeichert werden ({ $error }).
app-save-interface-failed = Die Oberflächeneinstellungen konnten nicht gespeichert werden ({ $error }).
app-service-needs-token = Der Ferrosky-Dienst auf diesem Computer verlangt eine Anmeldung. Wähle „Computer mit Ferrosky suchen und anmelden“ und gib das Passwort ein, oder gib unten ein Token ein.
app-dither-failed = Dithering fehlgeschlagen: { $error }
app-job-progress = { $job }: { $stage }, { $percent } %
app-job-progress-exposing = { $job }: belichtet, { $percent } %
app-capture-progress = Bild { $frame } von { $count }, noch { $left }{ $stage ->
    [downloading] , wird heruntergeladen
    [saving] , wird gespeichert
   *[other] {""}
}

hips-intro = Lade Himmelsbilder zur Offline-Nutzung auf den verbundenen Rechner. Höhere Stufen enthalten die niedrigeren und zeigen mehr Details.
hips-connect = Verbinde dich mit einem Rechner, um seine Himmelsbilder zu verwalten.
hips-refresh = Aktualisieren
hips-cancel = Anhalten
hips-failed = Vorgang fehlgeschlagen. Aktualisiere die Ansicht, um die gespeicherten Dateien zu prüfen.
hips-stopped = Angehalten. Beim Fortsetzen werden nur fehlende Dateien geladen.
hips-finished = Abgeschlossen
hips-stored = Gespeichert
hips-free = Frei auf dem Rechner
hips-confirm = Alle heruntergeladenen DSS2-Bilder auf diesem Rechner löschen? Das betrifft alle Auflösungen.
hips-keep = Bilder behalten
hips-delete = Alle DSS2-Bilder löschen
hips-order = Detailstufe
hips-files = Dateien gespeichert
hips-ready = Auf dieser Stufe offline verfügbar
hips-needed = Zusätzlicher Speicherbedarf ca.
hips-space = Zu wenig Platz. Wähle eine niedrigere Stufe oder schaffe Platz auf dem Rechner.
hips-download = Herunterladen
hips-resume = Fehlende Dateien laden
hips-job = DSS2-Bilder herunterladen
hips-clear = Daten löschen
hips-title = DSS2 Color / STScI, NASA, CDS

atlas-pack-upload = PNG auswählen ...
atlas-pack-help = 2:1-PNG mit transparentem Himmel wählen. Norden liegt links, Osten bei einem Viertel der Breite. Der Upload ersetzt das eigene Panorama auf dem verbundenen Rechner.
atlas-pack-error = PNG-Format, Transparenz und Größe prüfen (maximal 4096 x 2048 und 8 MiB).
atlas-dss = Himmelsbild
atlas-survey = Himmelsaufnahme
atlas-survey-help = Nur DSS2 Color gibt es auch ohne Internet. Die anderen lädt Ferrosky, während du sie ansiehst.
atlas-survey-credit = { $survey }: { $credit }
atlas-survey-down = { $survey } antwortet nicht. Du siehst DSS2 Color.
atlas-survey-retry = Erneut versuchen
atlas-survey-empty = { $survey } hat von dieser Stelle keine Bilder. Wähle unter Ebenen eine andere Himmelsaufnahme.
atlas-show = In Celestia Atlas zeigen
atlas-find = Objekt suchen, z. B. M 31
atlas-layers = Ebenen
atlas-frame = Bildausschnitt
atlas-zoom-in = Vergrößern
atlas-zoom-out = Verkleinern
atlas-grid = Koordinatennetz
atlas-labels = Namen
atlas-mirror = Seitenverkehrt
atlas-horizon = Landschaft
atlas-online = Fehlende Bilder aus dem Internet laden
atlas-no-site = Trage zuerst deinen Standort in den Einstellungen ein.
atlas-chart = Himmelskarte. Pfeiltasten zum Verschieben, Plus und Minus zum Zoomen, Eingabe zur Auswahl.
atlas-empty = Keine Objekte gefunden
atlas-missing = Für diesen Ausschnitt fehlen Himmelsbilder.
atlas-center = Anfahren und zentrieren
atlas-sequence = Zur Sequenz
atlas-downloads = Himmelsbilder laden
atlas-overlap = Überlappung
atlas-angle = Drehung
atlas-manual = Andere Kamera oder Optik
atlas-pixel = Pixelgröße
atlas-focal = Brennweite
atlas-no-camera = Verbinde eine Kamera oder gib eine andere Optik ein.
atlas-saved = Gemerkt
atlas-save = Mosaik merken
atlas-mosaic-title = Mosaiksequenz
atlas-append = Felder an die aktive Sequenz anhängen
atlas-append-note = Start- und Endaktionen bleiben erhalten. Anhängen setzt den Verlauf im Editor zurück.
atlas-append-action = Felder anhängen
atlas-no-area = Der aktiven Sequenz fehlt der Zielbereich. Bitte eine neue Sequenz erstellen.
atlas-offset = Azimut am linken Rand
atlas-apply = Übernehmen
atlas-invalid = Gib Datum und Uhrzeit so ein: 24.12.2026 21:30
atlas-pause = Pause
atlas-play = Abspielen
atlas-horizontal = Horizont waagerecht
atlas-north = Nord
atlas-east = Ost
atlas-south = Süd
atlas-west = West
atlas-field-missing = Kamera verbinden und Brennweite im Profil einstellen.
atlas-footprint = Bildfeld zeigen
atlas-pa = Positionswinkel (manuell)
atlas-fit = Bildfeld einpassen
atlas-legend = Das Kreuz ist die Position des Teleskops, gestrichelt das Bildfeld der Kamera.
atlas-time = Zeit
atlas-locate = Teleskop zeigen
atlas-follow = Folgen
atlas-unfollow = Folgen beenden
atlas-now = Jetzt
atlas-simulation = Zeitvorschau: { $time }
atlas-no-mount = Die Montierung meldet keine Position.
atlas-middle = Kartenmitte
atlas-telescope = Teleskop
atlas-pack = Landschaftsbild
atlas-pack-none = Einfacher Horizont
atlas-pack-custom = Eigenes Panorama
atlas-pack-meadow = Wiese
atlas-pack-own = Eigenes Panorama verwenden
atlas-keep = Merken
atlas-below-horizon = steht unter dem Horizont
atlas-set = untergegangen
atlas-altitude = Höhe { $degrees }°
atlas-visible-until = sichtbar bis { $time }
atlas-visible-from = sichtbar ab { $time }
atlas-reason-mount = Verbinde zuerst die Montierung, um das Teleskop hierhin zu bewegen.
atlas-reason-preview = In der Zeitvorschau bewegt sich das Teleskop nicht.
atlas-reason-busy = Die Montierung ist gerade beschäftigt.
atlas-reason-camera = Zum genauen Zentrieren fehlt eine freie Kamera.
atlas-clock = Datum und Uhrzeit
atlas-clock-hint = Zeigt den Himmel zu einer anderen Zeit.
atlas-back-to-now = Zurück zu jetzt
atlas-look = Blick nach
atlas-columns = Spalten
atlas-rows = Zeilen
atlas-sensor-width = Sensorbreite (px)
atlas-sensor-height = Sensorhöhe (px)
atlas-field = Bildfeld { $width }° x { $height }°, { $scale }" pro Pixel
atlas-frame-remove = Ausschnitt entfernen
atlas-file-choose = Aus Bild übernehmen
atlas-file-browse = Bild auf dem Ferrosky-Rechner
atlas-file-up = Zurück
atlas-file-more = Weitere anzeigen
atlas-file-none = Hier liegen keine FITS- oder XISF-Bilder.
atlas-file-choosing = Wähle ein FITS- oder XISF-Bild.
atlas-file-sending = Bild wird übertragen
atlas-file-solving = Position des Bildes wird bestimmt
atlas-file-read = Ausschnitt übernommen, die Position stand im Bild.
atlas-file-solved = Ausschnitt übernommen, die Position kommt vom Plate Solving.
atlas-file-differs = Das Bild zeigt { $width }° x { $height }°, deine Kamera { $own_width }° x { $own_height }°. Die dünne Linie ist das Bildfeld des Bildes.
atlas-file-field = Das Bild zeigt { $width }° x { $height }°. Die dünne Linie ist sein Bildfeld.
atlas-file-network = Dateien von Netzwerkpfaden öffnet Ferrosky nicht. Kopiere das Bild zuerst auf diesen Rechner.
app-exit-question = Ferrosky schließen?
app-exit-local = Ferrosky läuft bei aktiven Aufträgen oder Guiding im Hintergrund weiter. Im Leerlauf kann es sich beenden und Verbindungen zu Handys und Browsern trennen.
app-exit-independent = Ferrosky auf dem verbundenen Computer und seine Aufträge laufen nach dem Schließen des Fensters weiter.
app-exit-close = Fenster schließen
app-exit-stay = Geöffnet lassen
app-start-graphics =
    Ferrosky kann sein Fenster nicht zeichnen. Bitte aktualisiere den Treiber der Grafikkarte. Bis dahin kannst du Ferrosky im Browser benutzen.

    { $reason }

    Ein Bericht liegt in { $folder }
app-start-failed =
    Ferrosky musste sich wegen eines Fehlers beenden. Bitte melde ihn auf GitHub und hänge die neueste Datei aus diesem Ordner an: { $folder }

    { $reason }
