## Guiding incidents (flight recorder): list, detail, frames and diagnosis.

## Failures and results.

incidents-error-decode = Das gespeicherte Bild konnte nicht dekodiert werden: { $error }
incidents-error-task = Das Bild konnte nicht aufbereitet werden: { $error }
incidents-error-write = { $path } konnte nicht geschrieben werden: { $error }
incidents-marked = Vorfall markiert; er wird gespeichert, sobald die Aufzeichnung endet.
incidents-kept = Vorfall wird behalten.
incidents-released = Vorfall wird nicht mehr behalten.
incidents-deleted = Vorfall gelöscht.
incidents-deleted-unkept =
    { $count ->
        [one] 1 nicht behaltener Vorfall gelöscht.
       *[other] { $count } nicht behaltene Vorfälle gelöscht.
    }
incidents-archive-saved = Archiv gespeichert unter { $path }

## Incident kinds, causes, timeline marks and guider states (daemon codes).

incidents-kind-star-lost = Leitstern verloren
incidents-kind-runaway = Guiding-Abweichung zu groß
incidents-kind-mount-not-responding = Montierung reagierte nicht
incidents-kind-settle-timeout = Stabilisierung dauerte zu lange
incidents-kind-camera-failure = Guidekamera ausgefallen
incidents-kind-mount-paused = Montierung pausiert
incidents-kind-calibration-failed = Kalibrierung fehlgeschlagen
incidents-kind-pulse-limited = Korrekturimpuls begrenzt
incidents-kind-pulse-output-failed = Korrekturimpuls fehlgeschlagen
incidents-kind-dec-flip-corrected = Dec-Korrektur umgekehrt
incidents-kind-spike = Ausreißer der Guiding-Abweichung
incidents-kind-manual = Manuelle Markierung
incidents-occurrences = { $title }, { $count }-mal
incidents-cause-clouds = Wolken
incidents-cause-dew = Tau
incidents-cause-field-jump = Bildfeld gesprungen
incidents-cause-guide-star-only = Nur der Leitstern betroffen
incidents-cause-drift-too-fast = Drift zu schnell
incidents-cause-mount-not-moving = Montierung bewegt sich nicht
incidents-cause-calibration-mismatch = Kalibrierung passt nicht
incidents-cause-mount-moved = Montierung wurde bewegt
incidents-cause-camera = Kameraproblem
incidents-cause-periodic-spike = Periodischer Ausreißer
incidents-cause-unclear = Unklar
incidents-likely-cause = Wahrscheinliche Ursache: { $cause }
incidents-marker-trigger = Auslöser
incidents-marker-recovered = erholt
incidents-marker-note = Notiz
incidents-marker-gap = Lücke
incidents-marker-end = Ende
incidents-omitted-disk-space = zu wenig Speicherplatz
incidents-omitted-budget = Speicherbudget erreicht
incidents-state-disconnected = Getrennt
incidents-state-connecting = Verbindet
incidents-state-stopped = Gestoppt
incidents-state-looping = Schleife
incidents-state-selected = Stern gewählt
incidents-state-calibrating = Kalibriert
incidents-state-guiding = Guiding
incidents-state-lost-lock = Stern verloren
incidents-state-reacquiring = Sucht Stern
incidents-state-paused = Pausiert
incidents-state-failed = Fehler
incidents-flag-star-lost = Stern verloren
incidents-flag-picture = mit Bild
incidents-flag-settling = Stabilisierung

## List.

incidents-title = Vorfälle
incidents-refresh = Aktualisieren
incidents-connect-daemon = Verbinde dich mit Ferrosky, um Vorfälle zu laden.
incidents-note = Notiz (optional)
incidents-mark = Vorfall markieren
    .tooltip = Speichert die letzten 2 Minuten und die nächsten 30 s Guiding
incidents-delete = Löschen
incidents-delete-unkept = Alle nicht behaltenen löschen...
incidents-delete-unkept-warning = Damit werden alle Vorfälle gelöscht, außer denen mit „Behalten“.
incidents-loading = Vorfälle werden geladen...
incidents-refresh-to-load = Aktualisiere, um Vorfälle zu laden.
incidents-recorder-off = Der Flugschreiber ist ausgeschaltet.
incidents-storage-line =
    { $used } von { $budget } belegt, höchstens { $max } Vorfälle{ $recording ->
        [yes] , Aufzeichnung läuft
       *[no] {""}
    }
incidents-empty = Keine Vorfälle aufgezeichnet. Sternverluste, große Ausreißer und manuelle Markierungen erscheinen hier.
incidents-row-kept = { $summary }, { $time }, Behalten

## Detail.

incidents-choose = Wähle einen Vorfall, um seine Bilder und die Diagnose zu sehen.
incidents-loading-incident = Vorfall wird geladen...
incidents-recording-now = Zeichnet auf
incidents-kept-chip = Behalten
incidents-keep = Behalten
    .tooltip = Behaltene Vorfälle werden nie automatisch ersetzt oder gesammelt gelöscht
incidents-save-archive = Archiv speichern...
    .tooltip = Schreibt ein ZIP mit Bildern, Einstellungen und Logs in deinen Downloads-Ordner
incidents-note-line = Notiz: { $note }
incidents-tags =
    { $profile }, { $camera }{ $simulator ->
        [yes] , Simulator
       *[no] {""}
    }
incidents-no-profile = Kein Profil
incidents-unknown-camera = Unbekannte Kamera
incidents-recording = Aufzeichnung
incidents-started = Beginn
incidents-frames = Bilder
incidents-storage = Speicher
incidents-diagnosis = Diagnose
incidents-no-diagnosis = Keine Diagnose für diesen Vorfall.
incidents-triggers = Auslöser ({ $count })
incidents-timeline = Zeitleiste ({ $count })
incidents-frames-omitted = Bilder ausgelassen: { $reason }
incidents-no-frames = Keine Bilder gespeichert.
incidents-select-frame = Wähle ein Bild aus der Liste, um es anzuzeigen.
incidents-no-image = Für dieses Bild ist keine Bilddatei gespeichert.
incidents-loading-image = Bild wird geladen...
incidents-marks-both = Zielposition und erkannter Stern
incidents-marks-lock = Zielposition
incidents-marks-star = erkannter Stern
incidents-marks-none = keine Positionsmarken
incidents-image-accessible = Guidebild { $number }, { $marks }
incidents-image-caption = Bild { $number }, { $width }x{ $height } px, Binning { $binning }, Ring: Zielposition, Kreuz: Stern
