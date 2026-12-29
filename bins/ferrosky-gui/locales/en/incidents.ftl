## Guiding incidents (flight recorder): list, detail, frames and diagnosis.

## Failures and results.

incidents-error-decode = The stored image could not be decoded: { $error }
incidents-error-task = The image could not be prepared: { $error }
incidents-error-write = Could not write { $path }: { $error }
incidents-marked = Incident marked; it is saved when the recording ends.
incidents-kept = Incident kept.
incidents-released = Incident released.
incidents-deleted = Incident deleted.
incidents-deleted-unkept =
    { $count ->
        [one] Deleted 1 incident that was not kept.
       *[other] Deleted { $count } incidents that were not kept.
    }
incidents-archive-saved = Archive saved to { $path }

## Incident kinds, causes, timeline marks and guider states (daemon codes).

incidents-kind-star-lost = Guide star lost
incidents-kind-runaway = Guiding error out of bounds
incidents-kind-mount-not-responding = Mount did not respond
incidents-kind-settle-timeout = Settling timed out
incidents-kind-camera-failure = Guide camera failed
incidents-kind-mount-paused = Mount paused
incidents-kind-calibration-failed = Calibration failed
incidents-kind-pulse-limited = Guide pulse limited
incidents-kind-pulse-output-failed = Guide pulse failed
incidents-kind-dec-flip-corrected = Dec correction reversed
incidents-kind-spike = Guiding error spike
incidents-kind-manual = Manual mark
incidents-occurrences = { $title }, { $count } occurrences
incidents-cause-clouds = Clouds
incidents-cause-dew = Dew
incidents-cause-field-jump = Field jump
incidents-cause-guide-star-only = Guide star only
incidents-cause-drift-too-fast = Drift too fast
incidents-cause-mount-not-moving = Mount not moving
incidents-cause-calibration-mismatch = Calibration does not match
incidents-cause-mount-moved = Mount moved
incidents-cause-camera = Camera problem
incidents-cause-periodic-spike = Periodic spike
incidents-cause-unclear = Unclear
incidents-likely-cause = Likely cause: { $cause }
incidents-marker-trigger = trigger
incidents-marker-recovered = recovered
incidents-marker-note = note
incidents-marker-gap = gap
incidents-marker-end = end
incidents-omitted-disk-space = not enough disk space
incidents-omitted-budget = storage budget reached
incidents-state-disconnected = Disconnected
incidents-state-connecting = Connecting
incidents-state-stopped = Stopped
incidents-state-looping = Looping
incidents-state-selected = Star selected
incidents-state-calibrating = Calibrating
incidents-state-guiding = Guiding
incidents-state-lost-lock = Star lost
incidents-state-reacquiring = Reacquiring
incidents-state-paused = Paused
incidents-state-failed = Failed
incidents-flag-star-lost = star lost
incidents-flag-picture = with picture
incidents-flag-settling = settling

## List.

incidents-title = Incidents
incidents-refresh = Refresh
incidents-connect-daemon = Connect to Ferrosky to load incidents.
incidents-note = Note (optional)
incidents-mark = Mark incident
    .tooltip = Saves the last 2 minutes and the next 30 s of guiding
incidents-delete = Delete
incidents-delete-unkept = Delete all not kept...
incidents-delete-unkept-warning = This removes all incidents except those marked Keep.
incidents-loading = Loading incidents...
incidents-refresh-to-load = Refresh to load incidents.
incidents-recorder-off = The flight recorder is switched off.
incidents-storage-line =
    { $used } of { $budget } used, max { $max } incidents{ $recording ->
        [yes] , recording
       *[no] {""}
    }
incidents-empty = No incidents recorded. Star losses, large excursions and manual marks show up here.
incidents-row-kept = { $summary }, { $time }, Kept

## Detail.

incidents-choose = Choose an incident to see its frames and diagnosis.
incidents-loading-incident = Loading incident...
incidents-recording-now = Recording
incidents-kept-chip = Kept
incidents-keep = Keep
    .tooltip = Kept incidents are never rotated out or deleted in bulk
incidents-save-archive = Save archive...
    .tooltip = Writes a zip with images, settings and logs to your Downloads folder
incidents-note-line = Note: { $note }
incidents-tags =
    { $profile }, { $camera }{ $simulator ->
        [yes] , simulator
       *[no] {""}
    }
incidents-no-profile = No profile
incidents-unknown-camera = Unknown camera
incidents-recording = Recording
incidents-started = Started
incidents-frames = Frames
incidents-storage = Storage
incidents-diagnosis = Diagnosis
incidents-no-diagnosis = No diagnosis for this incident.
incidents-triggers = Triggers ({ $count })
incidents-timeline = Timeline ({ $count })
incidents-frames-omitted = Frames omitted: { $reason }
incidents-no-frames = No frames stored.
incidents-select-frame = Select a frame to see its image.
incidents-no-image = This frame has no stored image.
incidents-loading-image = Loading frame image...
incidents-marks-both = lock position and detected star
incidents-marks-lock = lock position
incidents-marks-star = detected star
incidents-marks-none = no position markers
incidents-image-accessible = Guide frame { $number }, { $marks }
incidents-image-caption = Frame { $number }, { $width }x{ $height } px, binning { $binning }, ring: lock position, cross: star
