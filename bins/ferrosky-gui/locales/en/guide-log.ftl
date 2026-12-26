## Guide log viewer (Guiding area): files, sessions, sections, statistics and charts.
## Numbers that need fixed decimals arrive pre-formatted as strings.

guide-log-title = Guide logs
guide-log-refresh = Refresh
guide-log-connect-to-load = Connect to Ferrosky to load guide logs.
guide-log-refresh-to-load = Refresh to load guide logs.
guide-log-empty = No guide logs yet. The internal guider writes one per night; PHD2 logs are found in its log folder.
guide-log-live = Live
guide-log-sessions = Sessions
guide-log-no-sessions = This log has no sessions.
guide-log-session = Session
guide-log-unknown-writer = unknown writer
guide-log-no-sections = No calibration or guiding
guide-log-skipped-lines = { $count ->
        [one] { $count } unreadable line skipped
       *[other] { $count } unreadable lines skipped
    }
guide-log-loading = Loading guide log...
guide-log-choose-log = Choose a guide log.
guide-log-choose-section = Choose a guiding or calibration section.
guide-log-incomplete = Incomplete
guide-log-no-pixel-scale = The log has no pixel scale
guide-log-pulses = Pulses
guide-log-markers = Markers
guide-log-advanced = Advanced
guide-log-reset-zoom = Reset chart zoom
guide-log-session-statistics = Session statistics
guide-log-loading-frames = Loading guide frames...
guide-log-detailed-statistics = Detailed statistics
guide-log-night = Night of { $night }
guide-log-section-calibration = Calibration { $time }
guide-log-section-guiding = Guiding { $span }
guide-log-frames = Frames
guide-log-frames-lost = { $count } lost
guide-log-peak-ra = Peak RA
guide-log-peak-dec = Peak Dec
guide-log-ra-drift = RA drift
guide-log-dec-drift = Dec drift
guide-log-duration = Duration
guide-log-polar-error = Polar error
guide-log-ra-oscillation = RA oscillation
guide-log-frame-summary = { $used } frames used, { $settling } dithering or settling, { $dithers } dither events
guide-log-error-axis = Error ({ $unit })
guide-log-star-lost = Star lost
guide-log-dither = Dither
guide-log-settled = Settled
guide-log-settle-failed = Settle failed
guide-log-error-description = RA and Dec guide error in { $unit }, { $frames ->
        [one] { $frames } guide frame
       *[other] { $frames } guide frames
    }
guide-log-pulse-axis = Pulse (ms)
guide-log-time-axis = Time since guiding started (s)
guide-log-ra-pulse = RA pulse (W+ / E−)
guide-log-dec-pulse = Dec pulse (N+ / S−)
guide-log-pulse-description = RA and Dec guiding pulses in milliseconds, positive west and north
guide-log-snr-description = Guide star signal-to-noise ratio, { $count } samples
guide-log-no-frames = This section has no guide frames.
guide-log-downsampled = Showing { $shown } of { $total } frames (largest excursions kept)
guide-log-chart-help = Drag to pan, scroll or pinch to zoom, double-click to reset.
guide-log-calibration-result = { $direction }: angle { $angle }, rate { $rate }, parity { $parity }
guide-log-no-calibration-steps = No calibration steps logged.
guide-log-calibration-description = Guide calibration path in pixels, { $steps } steps
guide-log-equipment = Equipment and settings
guide-log-profile = Profile
guide-log-camera = Camera
guide-log-mount = Mount
guide-log-pixel-scale = Pixel scale
guide-log-focal-length = Focal length
guide-log-binning = Binning
guide-log-exposure = Exposure
guide-log-ra-algorithm = RA algorithm
guide-log-dec-algorithm = Dec algorithm
guide-log-dec-guide-mode = Dec guide mode
guide-log-max-pulse = Max pulse RA / Dec
guide-log-pointing = Pointing
guide-log-alt-az = Alt / Az
guide-log-pier-side = Pier side
guide-log-lock-position = Lock position
guide-log-star-hfd = Star HFD
guide-log-raw-header = Raw header
