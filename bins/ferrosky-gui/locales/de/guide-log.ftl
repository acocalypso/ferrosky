## Guide log viewer (Guiding area): files, sessions, sections, statistics and charts.
## Numbers that need fixed decimals arrive pre-formatted as strings.

guide-log-title = Guiding-Protokolle
guide-log-refresh = Aktualisieren
guide-log-connect-to-load = Verbinde dich mit Ferrosky, um Guiding-Protokolle zu laden.
guide-log-refresh-to-load = Aktualisiere, um Guiding-Protokolle zu laden.
guide-log-empty = Noch keine Guiding-Protokolle. Der interne Guider schreibt eines pro Nacht; PHD2-Protokolle liegen in dessen Protokollordner.
guide-log-live = Live
guide-log-sessions = Sitzungen
guide-log-no-sessions = Dieses Protokoll enthält keine Sitzungen.
guide-log-session = Sitzung
guide-log-unknown-writer = unbekanntes Programm
guide-log-no-sections = Keine Kalibrierung und kein Guiding
guide-log-skipped-lines = { $count ->
        [one] { $count } unlesbare Zeile übersprungen
       *[other] { $count } unlesbare Zeilen übersprungen
    }
guide-log-loading = Guiding-Protokoll wird geladen...
guide-log-choose-log = Wähle ein Guiding-Protokoll.
guide-log-choose-section = Wähle einen Guiding- oder Kalibrierabschnitt.
guide-log-incomplete = Unvollständig
guide-log-no-pixel-scale = Das Protokoll enthält keinen Abbildungsmaßstab
guide-log-pulses = Impulse
guide-log-markers = Markierungen
guide-log-advanced = Erweitert
guide-log-reset-zoom = Diagrammzoom zurücksetzen
guide-log-session-statistics = Sitzungsstatistik
guide-log-loading-frames = Guiding-Bilder werden geladen...
guide-log-detailed-statistics = Detaillierte Statistik
guide-log-night = Nacht vom { $night }
guide-log-section-calibration = Kalibrierung { $time }
guide-log-section-guiding = Guiding { $span }
guide-log-frames = Bilder
guide-log-frames-lost = { $count } verloren
guide-log-peak-ra = Spitze RA
guide-log-peak-dec = Spitze Dec
guide-log-ra-drift = RA-Drift
guide-log-dec-drift = Dec-Drift
guide-log-duration = Dauer
guide-log-polar-error = Polfehler
guide-log-ra-oscillation = RA-Oszillation
guide-log-frame-summary = { $used } Bilder verwendet, { $settling } beim Dithern oder Stabilisieren, { $dithers } Dither-Ereignisse
guide-log-error-axis = Abweichung ({ $unit })
guide-log-star-lost = Leitstern verloren
guide-log-dither = Dithern
guide-log-settled = Stabil
guide-log-settle-failed = Stabilisierung fehlgeschlagen
guide-log-error-description = RA- und Dec-Guiding-Abweichung in { $unit }, { $frames ->
        [one] { $frames } Guiding-Bild
       *[other] { $frames } Guiding-Bilder
    }
guide-log-pulse-axis = Impuls (ms)
guide-log-time-axis = Zeit seit Guiding-Start (s)
guide-log-ra-pulse = RA-Impuls (W+ / O−)
guide-log-dec-pulse = Dec-Impuls (N+ / S−)
guide-log-pulse-description = RA- und Dec-Guiding-Impulse in Millisekunden, positiv nach Westen und Norden
guide-log-snr-description = Signal-Rausch-Verhältnis des Leitsterns, { $count } Messwerte
guide-log-no-frames = Dieser Abschnitt enthält keine Guiding-Bilder.
guide-log-downsampled = { $shown } von { $total } Bildern angezeigt (größte Ausschläge bleiben erhalten)
guide-log-chart-help = Ziehen zum Verschieben, Scrollen oder Zwei-Finger-Geste zum Zoomen, Doppelklick zum Zurücksetzen.
guide-log-calibration-result = { $direction }: Winkel { $angle }, Rate { $rate }, Parität { $parity }
guide-log-no-calibration-steps = Keine Kalibrierschritte protokolliert.
guide-log-calibration-description = Kalibrierweg des Guidings in Pixeln, { $steps } Schritte
guide-log-equipment = Ausrüstung und Einstellungen
guide-log-profile = Profil
guide-log-camera = Kamera
guide-log-mount = Montierung
guide-log-pixel-scale = Abbildungsmaßstab
guide-log-focal-length = Brennweite
guide-log-binning = Binning
guide-log-exposure = Belichtung
guide-log-ra-algorithm = RA-Algorithmus
guide-log-dec-algorithm = Dec-Algorithmus
guide-log-dec-guide-mode = Dec-Guiding-Modus
guide-log-max-pulse = Max. Impuls RA / Dec
guide-log-pointing = Ausrichtung
guide-log-alt-az = Alt / Az
guide-log-pier-side = Säulenseite
guide-log-lock-position = Zielposition
guide-log-star-hfd = Stern-HFD
guide-log-raw-header = Roher Protokollkopf
